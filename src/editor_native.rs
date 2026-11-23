//! A native macOS text editor embedded over the graph pane.
//!
//! `NSTextView` inside an `NSScrollView` is added as a subview of gpui's content view, so
//! selection, mouse placement, clipboard, undo/redo, IME, spell checking and the standard
//! AppKit key bindings come from AppKit instead of being re-implemented here. A local key
//! monitor intercepts only the commands the viewer owns (`⌘s`, `Esc`, `⌘q`) and queues them
//! for the gpui poll, which then saves the file or closes the editor on the app loop.
//!
//! The session owns the subview; dropping it removes the view and the monitor.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, Sel};
use objc2::{msg_send as objc_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSBorderType, NSColor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSFont, NSFontAttributeName, NSFontWeightRegular,
    NSForegroundColorAttributeName, NSGraphicsContext, NSResponder, NSScrollView, NSTextContainer,
    NSTextView, NSView, NSViewBoundsDidChangeNotification, NSWindow, NSStringDrawing,
};
use objc2_foundation::{
    NSDictionary, NSEdgeInsets, NSNotification, NSNotificationCenter, NSPoint, NSRange, NSRect,
    NSSize, NSString,
};

/// Commands the viewer owns while the native editor has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Save,
    Close,
    Quit,
    ToggleWrap,
    FocusEditor,
    ToggleTerminal,
}

/// Which AppKit view owns the keyboard while the editor overlay is present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusTarget {
    Editor,
    Terminal,
}

/// Map the view's terminal-focus flag onto an AppKit first-responder target.
pub fn focus_target(terminal: bool) -> FocusTarget {
    if terminal {
        FocusTarget::Terminal
    } else {
        FocusTarget::Editor
    }
}

/// Only apply focus when it actually changed; `None` means an unchanged state.
pub fn focus_change(last: Option<bool>, terminal: bool) -> Option<bool> {
    (last != Some(terminal)).then_some(terminal)
}

/// What `Esc` does: the first press on a dirty buffer arms the warning, the second discards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Esc {
    Warn,
    Close,
}

/// `⌘s` saves, `⌘q` quits; plain typing is never intercepted.
pub fn command_for(chars: Option<&str>, command: bool) -> Option<Command> {
    if !command {
        return None;
    }
    match chars {
        Some("s") | Some("S") => Some(Command::Save),
        Some("q") | Some("Q") => Some(Command::Quit),
        _ => None,
    }
}

/// Whether `⌥z` (Alt, without Command) was pressed; `charactersIgnoringModifiers` makes
/// this case-insensitive, including with Shift held.
pub fn wrap_shortcut(chars: Option<&str>, alt: bool, command: bool) -> bool {
    alt && !command && chars.is_some_and(|key| key.eq_ignore_ascii_case("z"))
}

/// Standard AppKit editing shortcuts handled by `NSTextView` rather than the viewer.
pub fn editing_action(chars: Option<&str>, command: bool, shift: bool) -> Option<&'static str> {
    if !command {
        return None;
    }
    let key = chars?;
    if key.eq_ignore_ascii_case("s") || key.eq_ignore_ascii_case("q") {
        return None;
    }
    if shift {
        return key.eq_ignore_ascii_case("z").then_some("redo:");
    }
    if key.eq_ignore_ascii_case("v") {
        Some("paste:")
    } else if key.eq_ignore_ascii_case("c") {
        Some("copy:")
    } else if key.eq_ignore_ascii_case("x") {
        Some("cut:")
    } else if key.eq_ignore_ascii_case("a") {
        Some("selectAll:")
    } else if key.eq_ignore_ascii_case("z") {
        Some("undo:")
    } else {
        None
    }
}

/// Registered selectors for the actions returned by [`editing_action`].
fn editing_selector(action: &str) -> Sel {
    match action {
        "paste:" => sel!(paste:),
        "copy:" => sel!(copy:),
        "cut:" => sel!(cut:),
        "selectAll:" => sel!(selectAll:),
        "undo:" => sel!(undo:),
        "redo:" => sel!(redo:),
        _ => unreachable!("unknown editing action: {action}"),
    }
}

/// A dirty buffer needs two Escape presses; a clean one closes immediately.
pub fn esc_action(dirty: bool, warn: bool) -> Esc {
    if dirty && !warn {
        Esc::Warn
    } else {
        Esc::Close
    }
}

/// `⌘q` follows the same confirm-then-proceed rule as `Esc`.
pub fn quit_action(dirty: bool, warn: bool) -> Esc {
    esc_action(dirty, warn)
}

/// Whether a second file may replace the current editor session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceDecision {
    Replace,
    Refuse,
}

/// A dirty buffer must never be silently discarded by switching files.
pub fn replace_decision(dirty: bool) -> ReplaceDecision {
    if dirty {
        ReplaceDecision::Refuse
    } else {
        ReplaceDecision::Replace
    }
}

pub fn dirty(current: &str, saved: &str) -> bool {
    current != saved
}

/// Frame for the native view in AppKit coordinates (`y` from the bottom unless flipped).
///
/// `x`/`top`/`width`/`height` are in the same points gpui uses; `content_h` is the content
/// view's height. Values are clamped to non-negative sizes and finite numbers so a degenerate
/// window cannot produce a NaN frame.
pub fn frame_rect(
    content_h: f32,
    x: f32,
    top: f32,
    width: f32,
    height: f32,
    flipped: bool,
) -> (f64, f64, f64, f64) {
    let finite = |value: f32, fallback: f32| {
        if value.is_finite() {
            value
        } else {
            fallback
        }
    };
    let height = finite(height, 0.).max(0.);
    let content_h = finite(content_h, 0.);
    let x = finite(x, 0.);
    let top = finite(top, 0.);
    let width = finite(width, 0.).max(0.);
    let y = if flipped {
        top
    } else {
        content_h - top - height
    };
    (
        f64::from(x),
        f64::from(y),
        f64::from(width),
        f64::from(height),
    )
}

const ESC_KEY_CODE: u16 = 53;
const FONT_SIZE: f64 = 12.;
const RULER_FONT_SIZE: f64 = 10.;

/// Split a pane into a left gutter and the remaining editor scroll view.
///
/// All inputs are sanitized so a degenerate layout can never produce NaN or negative
/// AppKit frames. The gutter never takes the pane's final point.
pub fn editor_frames(
    pane: (f64, f64, f64, f64),
    gutter_width: f64,
) -> ((f64, f64, f64, f64), (f64, f64, f64, f64)) {
    let finite = |value: f64| if value.is_finite() { value } else { 0. };
    let x = finite(pane.0);
    let y = finite(pane.1);
    let width = finite(pane.2).max(0.);
    let height = finite(pane.3).max(0.);
    let gutter_width = finite(gutter_width)
        .max(0.)
        .min((width - 1.).max(0.));
    (
        (x, y, gutter_width, height),
        (x + gutter_width, y, (width - gutter_width).max(1.), height),
    )
}

/// UTF-16 offsets of every logical line start, including one after a trailing newline.
/// `\r\n` is counted as a single break in NSString's UTF-16 coordinate system.
pub fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    let mut units = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => {
                units += 1;
                starts.push(units);
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    units += 2;
                } else {
                    units += 1;
                }
                starts.push(units);
            }
            _ => units += ch.len_utf16(),
        }
    }
    starts
}

/// 1-based line number containing a UTF-16 offset, clamped to the last line.
pub fn line_number_at(starts: &[usize], offset: usize) -> usize {
    starts.partition_point(|&start| start <= offset).max(1)
}

/// Keep only line fragments that start a logical line, so wrapped rows get no label.
pub fn numbered_fragments(starts: &[usize], fragment_offsets: &[usize]) -> Vec<(usize, usize)> {
    fragment_offsets
        .iter()
        .enumerate()
        .filter_map(|(fragment, &offset)| {
            starts
                .binary_search(&offset)
                .ok()
                .map(|_| (fragment, line_number_at(starts, offset)))
        })
        .collect()
}

/// Gutter thickness: two digits minimum plus padding, and one glyph per extra digit.
pub fn ruler_width(line_count: usize, char_width: f64) -> f64 {
    let unit = if char_width.is_finite() && char_width > 0. {
        char_width
    } else {
        7.0
    };
    // Two extra cells beyond the largest line number: one for padding, one to grow at
    // 10, 100, ... without letting the digits crowd the text.
    let digits = (line_count.max(1).checked_ilog10().unwrap_or(0) + 3).max(2) as usize;
    digits as f64 * unit
}

/// Intersect a dirty rect with the ruler bounds, dropping invalid rects entirely.
pub fn ruler_background_rect(
    dirty: (f64, f64, f64, f64),
    bounds: (f64, f64, f64, f64),
) -> (f64, f64, f64, f64) {
    let values = [
        dirty.0, dirty.1, dirty.2, dirty.3, bounds.0, bounds.1, bounds.2, bounds.3,
    ];
    if values.iter().any(|value| !value.is_finite()) {
        return (0., 0., 0., 0.);
    }
    let sanitize = |(x, y, width, height): (f64, f64, f64, f64)| {
        let size = |value: f64| if value > 0. { value } else { 0. };
        (x, y, size(width), size(height))
    };
    let (dx, dy, dw, dh) = sanitize(dirty);
    let (bx, by, bw, bh) = sanitize(bounds);
    let x = dx.max(bx);
    let y = dy.max(by);
    let width = ((dx + dw).min(bx + bw) - x).max(0.);
    let height = ((dy + dh).min(by + bh) - y).max(0.);
    if width == 0. || height == 0. {
        (x, y, 0., 0.)
    } else {
        (x, y, width, height)
    }
}

/// Map a line-fragment y from text-container space into text-view space.
pub fn fragment_ruler_y(fragment_y: f64, container_origin_y: f64) -> f64 {
    fragment_y + container_origin_y
}

fn ruler_font() -> Retained<NSFont> {
    NSFont::monospacedSystemFontOfSize_weight(RULER_FONT_SIZE, unsafe { NSFontWeightRegular })
}

fn editor_background() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.09, 0.09, 0.11, 1.0)
}

#[derive(Default)]
struct GutterIvars {
    text_view: Cell<Option<Retained<NSTextView>>>,
}

objc2::define_class!(
    #[unsafe(super(NSView))]
    #[ivars = GutterIvars]
    struct GutterView;

    // The retained view lives in the ivars declared above:
    /*
    text_view: Retained<NSTextView>,
    */

    impl GutterView {
        #[unsafe(method(setTextView:))]
        fn set_text_view(&self, view: &NSTextView) {
            let text_view = unsafe {
                Retained::retain(view as *const NSTextView as *mut NSTextView)
            };
            self.ivars().text_view.set(text_view);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty_rect: NSRect) {
            let Some(text_view) = self.ivars().text_view.take() else {
                return;
            };
            self.ivars().text_view.set(Some(text_view.clone()));
            let Some(manager) = (unsafe { text_view.layoutManager() }) else {
                return;
            };
            let Some(container) = (unsafe { text_view.textContainer() }) else {
                return;
            };
            let Some(scroll) = text_view.enclosingScrollView() else {
                return;
            };
            let clip = scroll.contentView();
            let visible = clip.convertRect_toView(clip.bounds(), Some(&text_view));
            let inset = text_view.textContainerOrigin();
            let container_rect = NSRect::new(
                NSPoint::new(visible.origin.x - inset.x, visible.origin.y - inset.y),
                visible.size,
            );

            // Fill only the gutter's own slice of the dirty rect, and clip explicitly so
            // the label pass can never paint over the neighbouring text view.
            let fill = ruler_background_rect(
                (
                    dirty_rect.origin.x,
                    dirty_rect.origin.y,
                    dirty_rect.size.width,
                    dirty_rect.size.height,
                ),
                (
                    self.bounds().origin.x,
                    self.bounds().origin.y,
                    self.bounds().size.width,
                    self.bounds().size.height,
                ),
            );
            if fill.2 > 0. && fill.3 > 0. {
                let context = NSGraphicsContext::currentContext();
                if let Some(context) = &context {
                    context.saveGraphicsState();
                }
                NSBezierPath::clipRect(self.bounds());
                editor_background().setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(fill.0, fill.1),
                    NSSize::new(fill.2, fill.3),
                ));
                if let Some(context) = &context {
                    context.restoreGraphicsState();
                }
            }

            let glyph_range =
                manager.glyphRangeForBoundingRect_inTextContainer(container_rect, &container);
            if glyph_range.length == 0 {
                return;
            }

            let starts = line_starts(&text_view.string().to_string());
            let offsets = Rc::new(RefCell::new(Vec::new()));
            let rects = Rc::new(RefCell::new(Vec::new()));
            let manager_for_block = manager.clone();
            let offsets_for_block = offsets.clone();
            let rects_for_block = rects.clone();
            let block = block2::RcBlock::new(
                move |fragment_rect: NSRect,
                      _used_rect: NSRect,
                      _container: NonNull<NSTextContainer>,
                      range: NSRange,
                      _stop: NonNull<Bool>| {
                    let index =
                        manager_for_block.characterIndexForGlyphAtIndex(range.location) as usize;
                    offsets_for_block.borrow_mut().push(index);
                    rects_for_block.borrow_mut().push(fragment_rect);
                },
            );
            manager.enumerateLineFragmentsForGlyphRange_usingBlock(glyph_range, &block);

            let font = ruler_font();
            let color = NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.45, 0.50, 1.0);
            let attribute_keys =
                unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
            let attributes: Retained<
                NSDictionary<objc2_foundation::NSAttributedStringKey, AnyObject>,
            > = NSDictionary::from_slices(
                &attribute_keys,
                &[&font as &AnyObject, &color as &AnyObject],
            );
            let scrolled = clip.bounds().origin.y;
            let flipped = self.isFlipped();
            let offset_values = offsets.borrow();
            for (fragment, line_number) in numbered_fragments(&starts, &offset_values) {
                let label = NSString::from_str(&line_number.to_string());
                let size = unsafe { label.sizeWithAttributes(Some(&attributes)) };
                let fragment_rect = rects.borrow()[fragment];
                let fragment_view_y = fragment_ruler_y(fragment_rect.origin.y, inset.y);
                let top = fragment_view_y - scrolled
                    + (fragment_rect.size.height - size.height) / 2.;
                let y = if flipped {
                    top
                } else {
                    self.bounds().size.height - top - size.height
                };
                let x = (self.bounds().size.width - size.width - 4.).max(2.);
                unsafe {
                    label.drawInRect_withAttributes(
                        NSRect::new(NSPoint::new(x, y), size),
                        Some(&attributes),
                    );
                }
            }
        }
    }
);

impl GutterView {
    objc2::extern_methods!(
        #[unsafe(method(setTextView:))]
        fn set_text_view_owned(&self, text_view: &NSTextView);
    );

    fn new(mtm: MainThreadMarker, text_view: &NSTextView) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(GutterIvars::default());
        // Layout installs the real frame; NSView needs a valid one at init time.
        let this: Retained<Self> = unsafe {
            objc_send![
                super(this),
                initWithFrame: NSRect::new(NSPoint::new(0., 0.), NSSize::new(1., 1.))
            ]
        };
        this.set_text_view_owned(text_view);
        this
    }
}

/// Live AppKit editor attached to the window.
pub struct Session {
    scroll: Retained<NSScrollView>,
    text: Retained<NSTextView>,
    content: Retained<NSView>,
    gpui_view: Retained<NSView>,
    window: Retained<NSWindow>,
    previous_responder: Option<Retained<NSResponder>>,
    monitor: Option<Retained<AnyObject>>,
    gutter: Retained<GutterView>,
    bounds_observer: Retained<objc2::runtime::ProtocolObject<dyn NSObjectProtocol>>,
    gutter_width: Cell<f64>,
    pane_rect: Cell<(f64, f64, f64, f64)>,
    ruler_lines: Cell<usize>,
    pending: Rc<RefCell<Option<Command>>>,
    wrap: bool,
    last_focus: Cell<Option<bool>>,
    container: Retained<NSTextContainer>,
    pub path: PathBuf,
    saved: String,
    warn: bool,
}

impl Session {
    /// Attach an editor over the pane for `path`, loading `text` into it.
    ///
    /// The frame is set later by [`Session::layout`] once the render knows the pane size.
    pub fn open(path: PathBuf, text: String) -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or_else(|| "editor needs the main thread".to_string())?;
        let app = NSApplication::sharedApplication(mtm);
        // gpui's window is not always key/main yet on the first render, so fall back to the
        // first visible application window.
        let window = app
            .keyWindow()
            .or_else(|| app.mainWindow())
            .or_else(|| {
                app.windows()
                    .iter()
                    .find(|window| window.isVisible())
            })
            .ok_or_else(|| "no window for the editor".to_string())?;
        let content = window
            .contentView()
            .ok_or_else(|| "the window has no content view".to_string())?;
        // gpui's host view is one of the content view's subviews; identify it by class
        // instead of assuming a position in the subview list.
        let gpui_view = content
            .subviews()
            .iter()
            .find(|view| view.class().name().to_bytes() == b"GPUIView")
            .ok_or_else(|| "the window has no GPUIView subview".to_string())?;

        // Start with a real frame so the document view is never zero-width before layout.
        let frame = NSRect::new(NSPoint::new(0., 0.), content.bounds().size);
        let text_view = NSTextView::initWithFrame(NSTextView::alloc(mtm), frame);

        text_view.setRichText(false);
        text_view.setAllowsUndo(true);
        text_view.setEditable(true);
        text_view.setSelectable(true);
        text_view.setDrawsBackground(true);
        text_view.setContinuousSpellCheckingEnabled(false);
        text_view.setSmartInsertDeleteEnabled(false);
        text_view.setAutomaticQuoteSubstitutionEnabled(false);
        text_view.setAutomaticDashSubstitutionEnabled(false);
        text_view.setAutomaticTextReplacementEnabled(false);
        text_view.setHorizontallyResizable(true);
        text_view.setVerticallyResizable(true);
        text_view.setMinSize(NSSize {
            width: 0.,
            height: 0.,
        });
        text_view.setMaxSize(NSSize {
            width: f64::MAX,
            height: f64::MAX,
        });
        text_view.setTextContainerInset(NSSize {
            width: 6.,
            height: 6.,
        });
        if let Some(font) = NSFont::userFixedPitchFontOfSize(FONT_SIZE) {
            text_view.setFont(Some(&font));
        }
        let background = editor_background();
        let foreground = NSColor::colorWithSRGBRed_green_blue_alpha(0.88, 0.88, 0.90, 1.0);
        text_view.setBackgroundColor(&background);
        text_view.setTextColor(Some(&foreground));
        text_view.setInsertionPointColor(Some(&foreground));
        text_view.setString(&NSString::from_str(&text));
        let container = unsafe { text_view.textContainer() }
            .ok_or_else(|| "the text view has no text container".to_string())?;
        container.setWidthTracksTextView(false);
        container.setContainerSize(NSSize {
            width: f64::MAX,
            height: f64::MAX,
        });

        let scroll = NSScrollView::new(mtm);
        // Keep the document's left edge fixed: no automatic (scroller-driven) insets.
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setContentInsets(NSEdgeInsets {
            top: 0.,
            left: 0.,
            bottom: 0.,
            right: 0.,
        });
        scroll.setBorderType(NSBorderType::NoBorder);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&background);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setFrame(frame);
        scroll.setDocumentView(Some(&text_view));
        content.addSubview(&scroll);
        scroll.setHasHorizontalScroller(true);
        scroll.tile();
        let clip = scroll.contentView();

        // The gutter is a plain sibling of the scroll view: this SDK's NSScrollView
        // never reserves clip space for a ruler, so the two are framed separately.
        let gutter = GutterView::new(mtm, &text_view);
        content.addSubview(&gutter);
        let digit_width = ruler_font().maximumAdvancement().width;
        let unit = if digit_width.is_finite() && digit_width > 0. {
            digit_width
        } else {
            7.0
        };
        let width = ruler_width(line_starts(&text).len(), unit);
        let origin = clip.bounds().origin;
        clip.scrollToPoint(NSPoint::new(origin.x.min(0.), origin.y));
        scroll.reflectScrolledClipView(&clip);
        // Track scrolling of the document: postsBoundsChangedNotifications(true) on the clip.
        scroll.contentView().setPostsBoundsChangedNotifications(true);
        let gutter_for_scroll = gutter.clone();
        let bounds_observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip as &AnyObject),
                None,
                &block2::RcBlock::new(move |_note: NonNull<NSNotification>| {
                    gutter_for_scroll.setNeedsDisplay(true);
                }),
            )
        };

        let previous_responder = window.firstResponder();
        let _ = window.makeFirstResponder(Some(&text_view));

        let pending: Rc<RefCell<Option<Command>>> = Rc::new(RefCell::new(None));
        let queue = pending.clone();
        // Keep the responder and its window alive for the monitor's lifetime; the monitor is
        // removed when this session drops, which also releases these captures.
        let editor_window = window.clone();
        let editor_text = text_view.clone();
        let editor_scroll = scroll.clone();
        let gpui_view_for_events = gpui_view.clone();
        let block = block2::RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a valid event for the lifetime of the call.
            let event = unsafe { event.as_ref() };
            let focused = editor_window.firstResponder().is_some_and(|first| {
                first.isEqual(Some(&*editor_text as &AnyObject))
            });
            if event.r#type() == NSEventType::LeftMouseDown {
                // Let AppKit handle the click normally, but tell gpui to stop routing keys.
                if let Some(content) = editor_window.contentView() {
                    let point = content.convertPoint_fromView(event.locationInWindow(), None);
                    if let Some(hit) = content.hitTest(point) {
                        let in_editor = hit.isEqual(Some(&*editor_text as &AnyObject))
                            || hit.isDescendantOf(&editor_scroll);
                        if in_editor {
                            *queue.borrow_mut() = Some(Command::FocusEditor);
                        }
                    }
                }
                return event as *const NSEvent as *mut NSEvent;
            }
            if !focused {
                return event as *const NSEvent as *mut NSEvent;
            }
            if event.r#type() == NSEventType::MouseMoved {
                gpui_view_for_events.mouseMoved(event);
                return event as *const NSEvent as *mut NSEvent;
            }
            if event.r#type() != NSEventType::KeyDown {
                return event as *const NSEvent as *mut NSEvent;
            }
            let flags = event.modifierFlags();
            let control = flags.contains(NSEventModifierFlags::Control);
            let command = flags.contains(NSEventModifierFlags::Command);
            let alt = flags.contains(NSEventModifierFlags::Option);
            let chars = event
                .charactersIgnoringModifiers()
                .map(|chars| chars.to_string());
            let backquote = matches!(chars.as_deref(), Some("`") | Some("~"))
                || event.keyCode() == 10;
            if control && !command && !alt && backquote {
                *queue.borrow_mut() = Some(Command::ToggleTerminal);
                return std::ptr::null_mut();
            }
            if wrap_shortcut(chars.as_deref(), alt, command) {
                *queue.borrow_mut() = Some(Command::ToggleWrap);
                return std::ptr::null_mut();
            }
            let queued = if event.keyCode() == ESC_KEY_CODE && !command {
                Some(Command::Close)
            } else {
                command_for(chars.as_deref(), command)
            };
            if let Some(item) = queued {
                *queue.borrow_mut() = Some(item);
                return std::ptr::null_mut();
            }
            let shift = event.modifierFlags().contains(NSEventModifierFlags::Shift);
            if let Some(action) = editing_action(chars.as_deref(), command, shift) {
                // Send the action to nil so NSApp dispatches it to the first responder.
                let app = NSApplication::sharedApplication(mtm);
                let selector = editing_selector(action);
                // SAFETY: `selector` is registered, and nil target/sender let AppKit
                // dispatch to the first responder on this main thread.
                unsafe { app.sendAction_to_from(selector, None, None) };
                return std::ptr::null_mut();
            }
            // Bypass window key equivalents: type directly into the focused text view.
            editor_text.keyDown(event);
            std::ptr::null_mut()
        });
        // SAFETY: the block returns either the original event or null, as AppKit requires.
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown
                    | NSEventMask::MouseMoved
                    | NSEventMask::LeftMouseDown,
                &block,
            )
        };

        Ok(Self {
            scroll,
            text: text_view,
            content,
            gpui_view,
            window,
            previous_responder,
            monitor,
            gutter,
            bounds_observer,
            gutter_width: Cell::new(width),
            pane_rect: Cell::new((0., 0., 0., 0.)),
            ruler_lines: Cell::new(line_starts(&text).len()),
            pending,
            wrap: false,
            last_focus: Cell::new(None),
            container,
            path,
            saved: text,
            warn: false,
        })
        .map(|session| {
            if session.wrap {
                session.apply_wrap_width();
            }
            session
        })
    }

    /// Keep the AppKit first responder in step with the view's terminal focus.
    pub fn sync_focus(&self, terminal: bool) {
        let Some(value) = focus_change(self.last_focus.get(), terminal) else {
            return;
        };
        self.last_focus.set(Some(value));
        let responder: Option<&NSResponder> = match focus_target(value) {
            FocusTarget::Terminal => Some(self.gpui_view.as_ref()),
            FocusTarget::Editor => Some(self.text.as_ref()),
        };
        let _ = self.window.makeFirstResponder(responder);
    }

    /// Size the text view and its container to the scroll view's actual clip view.
    fn apply_wrap_width(&self) {
        self.scroll.tile();
        let width = self.scroll.contentView().bounds().size.width;
        let clip_height = self.scroll.contentView().bounds().size.height;
        let height = self.text.frame().size.height.max(clip_height);
        self.text.setFrameSize(NSSize { width, height });
        self.text.setHorizontallyResizable(false);
        self.text.setVerticallyResizable(true);
        self.text.setMaxSize(NSSize {
            width,
            height: f64::MAX,
        });
        self.container.setWidthTracksTextView(true);
        self.container.setContainerSize(NSSize {
            width,
            height: f64::MAX,
        });
        self.scroll.setHasHorizontalScroller(false);
        self.scroll.tile();
        let clip = self.scroll.contentView();
        let origin = clip.bounds().origin;
        clip.scrollToPoint(NSPoint::new(origin.x.min(0.), origin.y));
        self.scroll.reflectScrolledClipView(&clip);
    }

    /// Move and resize the subview for a pane whose top-left corner is `(x, top)` in gpui points.
    /// Recompute gutter width and invalidate it when lines or layout changed.
    pub fn refresh_ruler(&self, layout_changed: bool) {
        let lines = line_starts(&self.current_text()).len();
        let digit_width = ruler_font().maximumAdvancement().width;
        let unit = if digit_width.is_finite() && digit_width > 0. {
            digit_width
        } else {
            7.0
        };
        let width = ruler_width(lines, unit);
        let mut grew = false;
        if width > self.gutter_width.get() {
            self.gutter_width.set(width);
            let (gutter_frame, scroll_frame) = editor_frames(self.pane_rect.get(), width);
            self.gutter.setFrame(NSRect::new(
                NSPoint::new(gutter_frame.0, gutter_frame.1),
                NSSize::new(gutter_frame.2, gutter_frame.3),
            ));
            self.scroll.setFrame(NSRect::new(
                NSPoint::new(scroll_frame.0, scroll_frame.1),
                NSSize::new(scroll_frame.2, scroll_frame.3),
            ));
            grew = true;
        }
        // A wider gutter narrows the scroll view, so wrap must be measured again.
        if grew && self.wrap {
            self.apply_wrap_width();
        }
        if layout_changed || lines != self.ruler_lines.get() {
            self.ruler_lines.set(lines);
            self.gutter.setNeedsDisplay(true);
        }
    }

    pub fn layout(&self, x: f32, top: f32, width: f32, height: f32) {
        let bounds = self.content.bounds();
        let content_h = bounds.size.height as f32;
        // The content view is normally not flipped, but AppKit may hand us a flipped one.
        let flipped = self.content.isFlipped();
        let pane = frame_rect(content_h, x, top, width, height, flipped);
        self.pane_rect.set(pane);
        let (gutter_frame, scroll_frame) = editor_frames(pane, self.gutter_width.get());
        self.gutter.setFrame(NSRect::new(
            NSPoint::new(gutter_frame.0, gutter_frame.1),
            NSSize::new(gutter_frame.2, gutter_frame.3),
        ));
        self.scroll.setFrame(NSRect::new(
            NSPoint::new(scroll_frame.0, scroll_frame.1),
            NSSize::new(scroll_frame.2, scroll_frame.3),
        ));
        if self.wrap {
            self.apply_wrap_width();
        }
        self.refresh_ruler(true);
    }

    /// Flip soft wrapping and reconfigure the text view, container and horizontal scroller.
    pub fn toggle_wrap(&mut self) {
        self.wrap = !self.wrap;
        if self.wrap {
            self.apply_wrap_width();
        } else {
            self.container.setWidthTracksTextView(false);
            self.text.setHorizontallyResizable(true);
            self.text.setMaxSize(NSSize {
                width: f64::MAX,
                height: f64::MAX,
            });
            self.container.setContainerSize(NSSize {
                width: f64::MAX,
                height: f64::MAX,
            });
            self.scroll.setHasHorizontalScroller(true);
            self.scroll.tile();
            let clip = self.scroll.contentView();
            let origin = clip.bounds().origin;
            clip.scrollToPoint(NSPoint::new(origin.x.min(0.), origin.y));
            self.scroll.reflectScrolledClipView(&clip);
            // A concrete width keeps the document view usable without wrapping; it can
            // still grow with the longest line because it stays horizontally resizable.
            let height = self.text.frame().size.height;
            self.text.setFrameSize(NSSize {
                width: self.scroll.frame().size.width.max(1.),
                height,
            });
        }
        self.refresh_ruler(true);
    }

    pub fn wrap_enabled(&self) -> bool {
        self.wrap
    }

    pub fn current_text(&self) -> String {
        self.text.string().to_string()
    }

    pub fn is_dirty(&self) -> bool {
        dirty(&self.current_text(), &self.saved)
    }

    pub fn warn(&self) -> bool {
        self.warn
    }

    pub fn arm_warning(&mut self) {
        self.warn = true;
    }

    pub fn take_command(&self) -> Option<Command> {
        self.pending.borrow_mut().take()
    }

    /// Queue a command from a gpui button; the poll handles it on the next tick.
    pub fn queue(&self, command: Command) {
        *self.pending.borrow_mut() = Some(command);
    }

    /// Write the buffer back to its file; only a successful write clears the dirty state.
    pub fn save(&mut self) -> Result<(), String> {
        let text = self.current_text();
        std::fs::write(&self.path, text.as_bytes())
            .map_err(|error| format!("save {} failed: {error}", self.path.display()))?;
        self.saved = text;
        self.warn = false;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            // SAFETY: the token comes from addLocalMonitor... and is removed exactly once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        // SAFETY: the observer token came from addObserverForName... and is removed once.
        unsafe {
            NSNotificationCenter::defaultCenter()
                .removeObserver(AsRef::<AnyObject>::as_ref(&*self.bounds_observer))
        };
        self.window
            .makeFirstResponder(self.previous_responder.as_deref());
        // Keep gpui's host view retained until the editor overlay is detached.
        let _ = &self.gpui_view;
        self.gutter.removeFromSuperview();
        self.scroll.removeFromSuperview();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragment_ruler_y_adds_the_container_origin() {
        assert_eq!(super::fragment_ruler_y(0., 6.), 6., "zero fragment still gets the origin");
        assert_eq!(super::fragment_ruler_y(12., 6.), 18.);
        assert_eq!(super::fragment_ruler_y(12., -6.), 6.);
        for (y, origin) in [(0., 0.), (1.5, -2.25), (f64::MAX, -f64::MAX), (f64::MIN, f64::MAX)] {
            assert!(super::fragment_ruler_y(y, origin).is_finite(), "finite inputs stay finite");
        }
        assert!(
            super::fragment_ruler_y(1., -3.) < super::fragment_ruler_y(1., 3.),
            "the origin must keep its sign"
        );
    }

    #[test]
    fn ruler_background_rect_is_intersected_with_bounds() {
        assert_eq!(
            super::ruler_background_rect((10., 20., 100., 100.), (0., 0., 50., 60.)),
            (10., 20., 40., 40.),
            "clip the dirty rect to the ruler bounds"
        );
        assert_eq!(
            super::ruler_background_rect((-10., -10., 30., 30.), (0., 0., 20., 20.)),
            (0., 0., 20., 20.),
            "a dirty rect starting outside but covering the ruler yields its bounds"
        );
        assert_eq!(
            super::ruler_background_rect((-10., 10., 30., 5.), (0., 0., 20., 20.)),
            (0., 10., 20., 5.),
            "a dirty rect starting outside keeps the bounds width and clamps the covered band"
        );
        assert_eq!(
            super::ruler_background_rect((-5., -5., 100., 100.), (1., 2., 30., 40.)),
            (1., 2., 30., 40.),
            "a dirty rect covering the ruler yields exactly its bounds"
        );
        assert_eq!(
            super::ruler_background_rect((2., 3., 4., 5.), (0., 0., 10., 10.)),
            (2., 3., 4., 5.),
            "a dirty rect inside the ruler is unchanged"
        );

        let zero_size = |got: (f64, f64, f64, f64)| {
            assert_eq!((got.2, got.3), (0., 0.), "rect must have no negative or non-finite size: {got:?}");
        };
        for (dirty, bounds) in [
            ((100., 100., 10., 10.), (0., 0., 20., 20.)),
            ((0., 0., 20., 20.), (100., 100., 10., 10.)),
            ((20., 0., 10., 10.), (0., 0., 20., 10.)),
            ((30., 0., 10., 10.), (0., 0., 20., 20.)),
            ((-10., 20., 30., 10.), (0., 0., 20., 20.)),
            ((f64::NAN, 0., 10., 10.), (0., 0., 20., 20.)),
            ((0., f64::INFINITY, 10., 10.), (0., 0., 20., 20.)),
            ((0., 0., f64::NEG_INFINITY, 10.), (0., 0., 20., 20.)),
            ((0., 0., 10., f64::NAN), (0., 0., 20., 20.)),
            ((0., 0., 10., 10.), (f64::NAN, 0., 20., 20.)),
            ((0., 0., 10., 10.), (0., 0., -20., 20.)),
            ((0., 0., -10., 10.), (0., 0., 20., 20.)),
            ((0., 0., 0., 0.), (0., 0., 20., 20.)),
            ((0., 0., 10., 10.), (5., 5., 0., 0.)),
        ] {
            zero_size(super::ruler_background_rect(dirty, bounds));
        }
    }

    #[test]
    fn ruler_fill_is_clipped_to_its_bounds() {
        let production = hover_production_source();
        let draw_at = production
            .find("drawRect:")
            .unwrap_or_else(|| panic!("the gutter must override drawRect:"));
        let draw = hover_region_after(production, draw_at, '{', '}');
        let compact: String = draw.chars().filter(|ch| !ch.is_whitespace()).collect();

        let fill_at = compact
            .find("fillRect(")
            .unwrap_or_else(|| panic!("fill the gutter background: {draw:?}"));
        let fill_call = hover_call_from(&compact, fill_at);
        for stale in ["dirty_rect", "dirtyRect"] {
            assert!(
                !fill_call.contains(stale),
                "never fill the raw dirty rect with {stale:?}: {fill_call:?}"
            );
        }
        let set_fill_at = compact
            .find("setFill(")
            .unwrap_or_else(|| panic!("set the gutter background color: {draw:?}"));
        assert!(set_fill_at < fill_at, "set the fill color first: {draw:?}");
        let label_at = ["drawInRect_withAttributes(", "drawAtPoint(", "drawInRect("]
            .iter()
            .filter_map(|needle| compact.find(needle))
            .min()
            .unwrap_or_else(|| panic!("draw line-number labels: {draw:?}"));
        assert!(fill_at < label_at, "fill before drawing labels: {draw:?}");

        if let Some(helper_at) = compact.find("ruler_background_rect(") {
            // If the draw path still uses the intersection helper, an explicit clip must
            // confine it to the gutter's own bounds.
            let compact_production: String =
                production.chars().filter(|ch| !ch.is_whitespace()).collect();
            assert!(
                compact_production.contains("pubfnruler_background_rect("),
                "define a public gutter-fill helper"
            );
            let clip_at = ["NSBezierPath::clipRect(", "clipRect(", "NSRectClip("]
                .iter()
                .filter_map(|needle| compact.find(needle))
                .min()
                .unwrap_or_else(|| panic!("explicitly clip before filling: {draw:?}"));
            let clip_call = hover_call_from(&compact, clip_at);
            assert!(
                clip_call.contains("bounds()") && !clip_call.contains("dirty"),
                "clip to the gutter's own bounds, not the dirty rect: {clip_call:?}"
            );
            assert!(helper_at < clip_at, "intersect before clipping: {draw:?}");
            assert!(clip_at < set_fill_at, "clip before setFill: {draw:?}");
            assert!(clip_at < fill_at, "clip before fillRect: {draw:?}");
        } else {
            // A plain NSView already clips its own frame: filling self.bounds() is enough.
            let fill_compact: String =
                fill_call.chars().filter(|ch| !ch.is_whitespace()).collect();
            assert!(
                fill_compact.contains("bounds()"),
                "fill only the gutter's own bounds: {fill_call:?}"
            );
        }
        assert!(
            hover_is_right_aligned(&compact),
            "keep labels inside the gutter by right-aligning from its width: {draw:?}"
        );
    }

    #[test]
    fn command_for_maps_only_viewer_commands() {
        assert_eq!(command_for(Some("s"), true), Some(Command::Save));
        assert_eq!(command_for(Some("q"), true), Some(Command::Quit));
        assert_eq!(command_for(Some("s"), false), None);
        assert_eq!(command_for(Some("a"), true), None);
        assert_eq!(command_for(None, true), None);
    }

    #[test]
    fn wrap_shortcut_is_option_z_only() {
        assert!(wrap_shortcut(Some("z"), true, false), "⌥z toggles wrap");
        assert!(wrap_shortcut(Some("Z"), true, false), "⌥Z toggles wrap case-insensitively");
        assert!(!wrap_shortcut(Some("z"), false, true), "⌘z still belongs to undo");
        assert!(!wrap_shortcut(Some("z"), false, false), "plain z must remain typing");
        // Shift is not a parameter: with charactersIgnoringModifiers, ⇧⌥Z still yields "Z".
        assert!(wrap_shortcut(Some("Z"), true, false), "⇧⌥Z toggles wrap");
        assert!(!wrap_shortcut(Some("z"), true, true), "⌥⌘z must not toggle wrap");
        assert!(!wrap_shortcut(Some("s"), true, false), "⌥s is not the wrap shortcut");
        assert!(!wrap_shortcut(None, true, false), "keyless option events have no action");
    }

    #[test]
    fn esc_needs_two_presses_only_for_dirty_buffers() {
        assert_eq!(esc_action(true, false), Esc::Warn);
        assert_eq!(esc_action(true, true), Esc::Close);
        assert_eq!(esc_action(false, false), Esc::Close);
        assert_eq!(esc_action(false, true), Esc::Close);
    }

    #[test]
    fn frame_rect_flips_and_clamps() {
        // Unflipped content: y counts from the bottom.
        assert_eq!(frame_rect(600., 0., 80., 800., 400., false), (0., 120., 800., 400.));
        // Flipped content: y counts from the top.
        assert_eq!(frame_rect(600., 0., 80., 800., 400., true), (0., 80., 800., 400.));
        // Degenerate values never produce NaN or negative sizes.
        let (x, y, w, h) = frame_rect(f32::NAN, f32::NAN, f32::NAN, -4., f32::NAN, false);
        assert!(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite());
        assert_eq!((w, h), (0., 0.));
    }

    #[test]
    fn editor_frames_split_pane_after_gutter() {
        assert_eq!(
            super::editor_frames((10., 20., 800., 400.), 40.),
            ((10., 20., 40., 400.), (50., 20., 760., 400.)),
            "the gutter takes the left edge and the scroll view starts after it"
        );
        assert_eq!(
            super::editor_frames((0., 0., 100., 50.), 0.),
            ((0., 0., 0., 50.), (0., 0., 100., 50.)),
            "a zero-width gutter leaves the pane untouched"
        );

        // A too-wide gutter still leaves at least one point for the text.
        let (gutter, scroll) = super::editor_frames((5., 6., 40., 30.), 100.);
        assert_eq!((gutter.0, gutter.1, gutter.2, gutter.3), (5., 6., 39., 30.));
        assert_eq!((scroll.1, scroll.2, scroll.3), (6., 1., 30.));
        assert!(
            (scroll.0 - (gutter.0 + gutter.2)).abs() < 1e-9,
            "the scroll frame must begin exactly where the gutter ends"
        );
        let (gutter, scroll) = super::editor_frames((0., 0., 0., 10.), 40.);
        assert_eq!(gutter.2, 0.);
        assert_eq!(scroll.2, 1., "even a zero-width pane keeps a 1pt scroll view");

        // Negative or non-finite inputs must never leak into AppKit frames.
        let (gutter, scroll) = super::editor_frames((0., 0., 100., 20.), -10.);
        assert_eq!(gutter.2, 0., "negative gutter widths clamp to zero");
        assert_eq!(scroll.2, 100.);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let (gutter, scroll) = super::editor_frames((3., 4., 100., 20.), bad);
            for value in [gutter.0, gutter.1, gutter.2, gutter.3, scroll.0, scroll.1, scroll.2, scroll.3] {
                assert!(value.is_finite(), "non-finite width {bad} produced {value}: {gutter:?} {scroll:?}");
            }
            assert!(gutter.2 >= 0. && gutter.3 >= 0. && scroll.2 >= 1. && scroll.3 >= 0.);
        }
        let (gutter, scroll) = super::editor_frames(
            (f64::NAN, f64::NEG_INFINITY, -5., f64::NAN),
            f64::NAN,
        );
        for value in [gutter.0, gutter.1, gutter.2, gutter.3, scroll.0, scroll.1, scroll.2, scroll.3] {
            assert!(value.is_finite(), "degenerate pane produced {gutter:?} {scroll:?}");
        }
        assert!(gutter.2 >= 0. && gutter.3 >= 0. && scroll.2 >= 1. && scroll.3 >= 0.);
    }

    #[test]
    fn quit_action_uses_the_same_confirmation_rule_as_esc() {
        for (dirty, warn) in [(true, false), (true, true), (false, false), (false, true)] {
            assert_eq!(quit_action(dirty, warn), esc_action(dirty, warn));
        }
        assert_eq!(quit_action(true, false), Esc::Warn);
        assert_eq!(quit_action(true, true), Esc::Close);
        assert_eq!(quit_action(false, false), Esc::Close);
    }

    #[test]
    fn replace_decision_refuses_to_discard_a_dirty_buffer() {
        assert_eq!(replace_decision(false), ReplaceDecision::Replace);
        assert_eq!(replace_decision(true), ReplaceDecision::Refuse);
    }

    #[test]
    fn drop_restores_the_previous_first_responder() {
        let source = include_str!("editor_native.rs");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("test-module marker");

        let struct_at = production.find("pub struct Session {").expect("Session struct");
        let session = &production[struct_at..];
        let session = &session[..session.find("\n}").expect("end of Session struct")];
        assert!(
            session.contains("previous_responder: Option<Retained<NSResponder>>"),
            "Session must retain the first responder it displaced: {session:?}"
        );

        let open_at = production.find("pub fn open(").expect("Session::open");
        let open = &production[open_at..];
        let open = &open[..open.find("\n    /// Move and resize").expect("end of Session::open")];
        let made_at = open.find("makeFirstResponder(").expect("open must focus the text view");
        let before_focus = &open[..made_at];
        assert!(
            before_focus.contains("window.firstResponder()"),
            "open must capture window.firstResponder() before focusing the text view: {before_focus:?}"
        );
        assert!(
            open.contains("previous_responder"),
            "open must store the captured responder on the session: {open:?}"
        );

        let drop_at = production.find("impl Drop for Session").expect("Drop for Session");
        let drop = &production[drop_at..];
        let restore_at = drop
            .find("makeFirstResponder(")
            .expect("Drop must restore the previous responder");
        let remove_at = drop
            .find("removeFromSuperview()")
            .expect("Drop removes the subview");
        assert!(
            restore_at < remove_at,
            "restore the previous responder before removeFromSuperview: {drop:?}"
        );
        assert!(
            drop[restore_at..].contains("previous"),
            "Drop must pass the captured responder to makeFirstResponder: {drop:?}"
        );
        assert!(
            !production.contains("msg_send!"),
            "use the typed first-responder API, not raw msg_send!: {production:?}"
        );
    }

    fn hover_production_source() -> &'static str {
        let source = include_str!("editor_native.rs");
        source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("test-module marker in src/editor_native.rs")
    }

    fn hover_region_after<'a>(source: &'a str, at: usize, open: char, close: char) -> &'a str {
        let start = source[at..]
            .find(open)
            .map(|index| at + index)
            .unwrap_or_else(|| panic!("missing {open:?} after offset {at}"));
        let mut depth = 0_i32;
        for (offset, ch) in source[start..].char_indices() {
            if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    return &source[start..=start + offset];
                }
            }
        }
        panic!("unbalanced {open:?}{close:?} region after offset {at}");
    }

    fn hover_is_right_aligned(compact: &str) -> bool {
        compact.contains("size.width-")
            || compact.contains("width-label")
            || (compact.contains("bounds()") && compact.contains("width-"))
    }

    fn hover_call_from<'a>(source: &'a str, at: usize) -> &'a str {
        let paren_at = source[at..]
            .find('(')
            .map(|index| at + index)
            .unwrap_or_else(|| panic!("call parenthesis after offset {at}"));
        let call = hover_region_after(source, paren_at, '(', ')');
        &source[at..paren_at + call.len()]
    }

    fn hover_field_name<'a>(session: &'a str, type_name: &str) -> &'a str {
        let field = session
            .lines()
            .find(|line| line.contains(type_name))
            .unwrap_or_else(|| panic!("Session must retain a {type_name}: {session:?}"));
        let name = field.trim().split(':').next().unwrap_or("").trim();
        assert!(!name.is_empty(), "name the retained {type_name} field: {field:?}");
        name
    }

    fn hover_wrap_width_from<'a>(branch: &'a str) -> (&'a str, &'a str) {
        let content_at = branch
            .find("contentView()")
            .unwrap_or_else(|| panic!("wrap width must come from the clip view: {branch:?}"));
        let mut width = None;
        for (start, _) in branch.match_indices("let ") {
            let end = branch[start..]
                .find(';')
                .map(|index| start + index)
                .unwrap_or(branch.len());
            let statement = &branch[start..end];
            if statement.contains("size.width") {
                width = Some((start, statement));
                break;
            }
        }
        let (start, statement) =
            width.unwrap_or_else(|| panic!("wrap width must be bound to a local: {branch:?}"));
        assert!(
            content_at < start + statement.len()
                && branch[..start + statement.len()].contains("bounds()"),
            "wrap width must use the clip view bounds width: {statement:?}"
        );
        let name = statement["let ".len()..]
            .split('=')
            .next()
            .unwrap_or("")
            .split(':')
            .next()
            .unwrap_or("")
            .trim();
        assert!(
            !name.is_empty() && name.chars().all(|ch| ch.is_alphanumeric() || ch == '_'),
            "name the clip-view width binding: {statement:?}"
        );
        (name, statement)
    }

    fn hover_wrap_helper(production: &str) -> (&str, &str) {
        for (at, _) in production.match_indices("fn ") {
            let name_at = at + "fn ".len();
            let name_len: usize = production[name_at..]
                .chars()
                .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                .map(char::len_utf8)
                .sum();
            let name = &production[name_at..name_at + name_len];
            let lowered = name.to_ascii_lowercase();
            if lowered.contains("wrap") && lowered.contains("width") {
                let body = hover_region_after(production, name_at, '{', '}');
                return (name, body);
            }
        }
        panic!("define one shared wrap-width helper used by toggle_wrap and layout");
    }

    fn hover_assert_clip_origin_reset(path: &str, label: &str) {
        let tile_at = path
            .find("tile()")
            .unwrap_or_else(|| panic!("{label} must tile after toggling the scroller: {path:?}"));
        let point_at = path[tile_at..]
            .find("scrollToPoint(")
            .map(|at| tile_at + at)
            .unwrap_or_else(|| {
                panic!("{label} must reset the clip origin with scrollToPoint: {path:?}")
            });
        let _reflect_at = path[point_at..]
            .find("reflectScrolledClipView(")
            .map(|at| point_at + at)
            .unwrap_or_else(|| {
                panic!(
                    "{label} must sync the clip view with reflectScrolledClipView: {path:?}"
                )
            });
        let origin_stmt = path[..point_at]
            .lines()
            .rev()
            .find(|line| {
                line.contains("let ")
                    && line.contains("bounds()")
                    && line.contains("origin")
            })
            .unwrap_or_else(|| {
                panic!("{label} must bind the post-tile clip origin: {path:?}")
            });
        let origin_at = path[..point_at].rfind(origin_stmt).unwrap();
        assert!(
            tile_at < origin_at,
            "{label} must read the clip origin after re-tiling: {path:?}"
        );
        let origin_name = origin_stmt.trim_start()["let ".len()..]
            .split('=')
            .next()
            .unwrap_or("")
            .split(':')
            .next()
            .unwrap_or("")
            .trim();
        assert!(
            !origin_name.is_empty()
                && origin_name.chars().all(|ch| ch.is_alphanumeric() || ch == '_'),
            "{label} must name the clip-origin binding: {origin_stmt:?}"
        );
        let reset = hover_call_from(path, point_at);
        let compact: String = reset.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            !compact.contains("NSPoint::new(0.")
                && !compact.contains("x:0")
                && compact.contains(&format!("{origin_name}.x")),
            "{label} must reset clip origin x from {origin_name}.x, not a literal 0: {reset:?}"
        );
        let x_expr = compact
            .split_once("NSPoint::new(")
            .map(|(_, args)| args)
            .and_then(|args| args.split_once(','))
            .map(|(x, _)| x)
            .unwrap_or(&compact);
        let min_zero = ["min(0.)", "min(0.0)", "min(0)"]
            .iter()
            .any(|clamp| x_expr.contains(&format!("{origin_name}.x.{clamp}")));
        let explicit_clamp = x_expr.contains("if")
            && ["<=0.", "<=0,", "<=0)"].iter().any(|bound| x_expr.contains(bound));
        assert!(
            min_zero || explicit_clamp,
            "{label} must clamp {origin_name}.x to <= 0 with .min(0.) or an explicit clamp: {reset:?}"
        );
    }

    #[test]
    fn toggle_wrap_switches_the_text_container() {
        let production = hover_production_source();

        let session_at = production
            .find("pub struct Session {")
            .expect("Session struct");
        let session = hover_region_after(production, session_at, '{', '}');
        assert!(
            session.lines().any(|line| line.trim().starts_with("wrap:")
                && line.contains("bool")),
            "Session must own the wrap flag: {session:?}"
        );
        let container_field = session
            .lines()
            .find(|line| line.contains("Retained<NSTextContainer>"))
            .unwrap_or_else(|| panic!("Session must retain its NSTextContainer: {session:?}"));
        let container_name = container_field
            .trim()
            .split(':')
            .next()
            .unwrap_or("")
            .trim();
        assert!(
            !container_name.is_empty(),
            "name the retained text container field: {container_field:?}"
        );
        let (helper_name, _) = hover_wrap_helper(production);

        let open_at = production.find("pub fn open(").expect("Session::open");
        let open = hover_region_after(production, open_at, '{', '}');
        let init_at = open.find("Ok(Self {").expect("Session initializer");
        let init = hover_region_after(open, init_at, '{', '}');
        assert!(init.contains("wrap: false"), "wrap must default to false: {init:?}");
        assert!(
            init.lines().any(|line| {
                let line = line.trim().trim_end_matches(',');
                line == container_name || line.starts_with(&format!("{container_name}:"))
            }),
            "open must store the text container on the session: {init:?}"
        );

        let toggle_at = production
            .find("pub fn toggle_wrap(")
            .expect("Session::toggle_wrap");
        let toggle = hover_region_after(production, toggle_at, '{', '}');
        assert!(
            toggle.contains("!self.wrap"),
            "toggle_wrap must flip the wrap flag: {toggle:?}"
        );
        let wrap_at = toggle.find("if self.wrap").expect("wrap on/off branches: {toggle:?}");
        let off_at = toggle
            .find("setWidthTracksTextView(false)")
            .expect("wrap off branch: {toggle:?}");
        assert!(wrap_at < off_at, "wrap on branch must come first: {toggle:?}");
        let on = &toggle[wrap_at..off_at];
        let off = &toggle[off_at..];
        assert!(
            on.contains(&format!("{helper_name}(")),
            "toggle_wrap's wrap-on branch must call {helper_name}: {on:?}"
        );
        for needle in [
            "setWidthTracksTextView(false)",
            "setHorizontallyResizable(true)",
            "setContainerSize(",
            "setHasHorizontalScroller(true)",
        ] {
            assert!(off.contains(needle), "wrap off must do {needle:?}: {off:?}");
        }
        let size_at = off.find("setContainerSize(").expect("container size in wrap off branch");
        let size = &off[size_at..(size_at + 180).min(off.len())];
        assert!(
            size.contains("f64::MAX") && size.contains("width"),
            "wrap off must restore an unbounded container width: {size:?}"
        );

        let layout_at = production.find("pub fn layout(").expect("Session::layout");
        let layout = hover_region_after(production, layout_at, '{', '}');
        assert!(layout.contains("if self.wrap"), "layout must branch on wrap: {layout:?}");
        let frame_at = layout
            .find("self.scroll.setFrame(")
            .expect("layout resizes the scroll view");
        let wrap_at = layout.find("if self.wrap").expect("layout wrap branch: {layout:?}");
        assert!(frame_at < wrap_at, "reapply wrap width after resizing: {layout:?}");
        let wrap = hover_region_after(layout, wrap_at, '{', '}');
        assert!(
            wrap.contains(&format!("{helper_name}(")),
            "layout's if self.wrap must call {helper_name}: {wrap:?}"
        );

        let drop_at = production
            .find("impl Drop for Session")
            .expect("Drop for Session");
        let drop = hover_region_after(production, drop_at, '{', '}');
        for needle in ["removeMonitor(", "makeFirstResponder(", "removeFromSuperview()"] {
            assert!(drop.contains(needle), "wrap must not change Drop: {drop:?}");
        }
    }

    #[test]
    fn wrap_width_tracks_the_pane_on_layout() {
        let production = hover_production_source();
        let session_at = production
            .find("pub struct Session {")
            .expect("Session struct");
        let session = hover_region_after(production, session_at, '{', '}');
        let text_name = hover_field_name(session, "Retained<NSTextView>");

        let layout_at = production.find("pub fn layout(").expect("Session::layout");
        let layout = hover_region_after(production, layout_at, '{', '}');
        let scroll_frame_at = layout
            .find("self.scroll.setFrame(")
            .expect("layout resizes the scroll view");
        let wrap_at = layout
            .find("if self.wrap")
            .expect("layout must branch on wrap: {layout:?}");
        assert!(
            scroll_frame_at < wrap_at,
            "wrap layout must run after the scroll view is resized: {layout:?}"
        );
        let wrap = hover_region_after(layout, wrap_at, '{', '}');
        let (helper_name, helper) = hover_wrap_helper(production);
        assert!(
            wrap.contains(&format!("{helper_name}(")),
            "layout's if self.wrap must call {helper_name}: {wrap:?}"
        );
        for needle in [
            "tile()",
            "contentView()",
            "bounds()",
            "setFrameSize(",
            "setWidthTracksTextView(true)",
            "setHorizontallyResizable(false)",
            "setHasHorizontalScroller(false)",
        ] {
            assert!(
                helper.contains(needle),
                "wrap-width helper must do {needle:?}: {helper:?}"
            );
        }
        let (width_name, width_line) = hover_wrap_width_from(helper);
        let tile_at = helper.find("tile()").expect("helper must tile the scroll view");
        let width_at = helper.find(width_line).expect("width source in helper: {helper:?}");
        assert!(
            tile_at < width_at,
            "helper must measure the clip view after tiling: {helper:?}"
        );
        let frame_at = helper
            .find(&format!("{text_name}.setFrameSize("))
            .unwrap_or_else(|| panic!("helper must set the text view frame width: {helper:?}"));
        assert!(width_at < frame_at, "helper must set the text frame from the clip width: {helper:?}");
        let frame_call = hover_call_from(helper, frame_at);
        assert!(
            frame_call.contains(width_name),
            "helper text frame width must be {width_name}: {frame_call:?}"
        );
        let max_at = helper.find("setMaxSize(").expect("text maxSize in helper");
        let max = &helper[max_at..(max_at + 180).min(helper.len())];
        assert!(
            max.contains(width_name),
            "helper maxSize width must use {width_name}: {max:?}"
        );
        let container_at = helper.find("setContainerSize(").expect("container size in helper");
        let container_call = hover_call_from(helper, container_at);
        assert!(
            container_call.contains(width_name),
            "helper container width must use {width_name}: {container_call:?}"
        );
    }

    #[test]
    fn wrap_width_is_the_clip_view_not_the_window() {
        let production = hover_production_source();
        let (helper_name, helper) = hover_wrap_helper(production);
        for stale in ["window.", "viewport", "content_h", "contentSize().width"] {
            assert!(
                !helper.contains(stale),
                "wrap-width helper must not derive width from {stale}: {helper:?}"
            );
        }
        assert!(
            helper.contains("contentView()")
                && helper.contains("bounds()")
                && helper.contains("size.width"),
            "wrap-width helper must derive width from the clip view bounds: {helper:?}"
        );

        let toggle_at = production
            .find("pub fn toggle_wrap(")
            .expect("Session::toggle_wrap");
        let toggle = hover_region_after(production, toggle_at, '{', '}');
        let wrap_at = toggle.find("if self.wrap").expect("wrap on/off branches: {toggle:?}");
        let off_at = toggle
            .find("setWidthTracksTextView(false)")
            .expect("wrap off branch: {toggle:?}");
        let on = &toggle[wrap_at..off_at];

        let layout_at = production.find("pub fn layout(").expect("Session::layout");
        let layout = hover_region_after(production, layout_at, '{', '}');
        let layout_wrap_at = layout.find("if self.wrap").expect("layout wrap branch: {layout:?}");
        let wrap_layout = hover_region_after(layout, layout_wrap_at, '{', '}');

        for (name, branch) in [("toggle_wrap", on), ("layout", wrap_layout)] {
            assert!(
                branch.contains(&format!("{helper_name}(")),
                "{name} wrap-on path must call {helper_name}: {branch:?}"
            );
            for stale in ["window.", "viewport", "content_h", "contentSize().width"] {
                assert!(
                    !branch.contains(stale),
                    "{name} must not compute wrap width from {stale}: {branch:?}"
                );
            }
        }
    }

    #[test]
    fn wrap_toggle_keeps_insets_and_clip_origin_stable() {
        let production = hover_production_source();

        let open_at = production.find("pub fn open(").expect("Session::open");
        let open = hover_region_after(production, open_at, '{', '}');
        assert!(
            open.contains("setAutomaticallyAdjustsContentInsets(false)"),
            "open must disable automatic content insets so left padding cannot shift: {open:?}"
        );
        let insets_at = open
            .find("setContentInsets(")
            .unwrap_or_else(|| panic!("open must zero the scroll view contentInsets: {open:?}"));
        let insets = hover_call_from(open, insets_at);
        assert!(
            insets.contains("NSEdgeInsets"),
            "contentInsets must be zeroed with an explicit NSEdgeInsets: {insets:?}"
        );
        let compact: String = insets.chars().filter(|ch| !ch.is_whitespace()).collect();
        for edge in ["top", "left", "bottom", "right"] {
            assert!(
                compact.contains(&format!("{edge}:0")),
                "contentInsets.{edge} must be 0: {insets:?}"
            );
        }

        let (helper_name, helper) = hover_wrap_helper(production);
        hover_assert_clip_origin_reset(helper, helper_name);

        let toggle_at = production
            .find("pub fn toggle_wrap(")
            .expect("Session::toggle_wrap");
        let toggle = hover_region_after(production, toggle_at, '{', '}');
        let off_at = toggle
            .find("setWidthTracksTextView(false)")
            .expect("wrap off branch: {toggle:?}");
        let off = &toggle[off_at..];
        hover_assert_clip_origin_reset(off, "wrap off");

        let frame_at = off
            .find("setFrameSize(")
            .unwrap_or_else(|| panic!("wrap off must restore the text frame: {off:?}"));
        let frame_call = hover_call_from(off, frame_at);
        let frame_compact: String =
            frame_call.chars().filter(|ch| !ch.is_whitespace()).collect();
        let width_expr = frame_compact
            .split("width:")
            .nth(1)
            .unwrap_or("")
            .split(|ch| ch == ',' || ch == '}')
            .next()
            .unwrap_or("");
        assert!(
            !width_expr.is_empty()
                && !width_expr.contains("contentView")
                && !width_expr.contains("bounds"),
            "wrap off must restore a usable text frame width, not the clip-view width: {frame_call:?}"
        );
    }

    #[test]
    fn mouse_moved_is_forwarded_to_gpui_while_the_editor_is_focused() {
        let production = hover_production_source();

        let registrations: Vec<&str> = production
            .match_indices("addLocalMonitorForEventsMatchingMask_handler(")
            .map(|(at, _)| hover_call_from(production, at))
            .collect();
        assert!(
            !registrations.is_empty(),
            "the native editor must install a local NSEvent monitor: {production:?}"
        );
        assert!(
            registrations.iter().any(|call| call.contains("MouseMoved")),
            "the local monitor mask must include NSEventMask::MouseMoved so AppKit forwards mouse moves: {registrations:?}"
        );

        let block = production
            .match_indices("RcBlock::new(")
            .map(|(at, _)| hover_region_after(production, at, '{', '}'))
            .find(|block| {
                block.contains("MouseMoved")
                    && (block.contains("mouseMoved(") || block.contains("mouseMoved:"))
            })
            .unwrap_or_else(|| {
                panic!("a monitor block must branch on MouseMoved and forward it: {production:?}")
            });
        let mouse_type_at = block
            .find("NSEventType::MouseMoved")
            .or_else(|| block.find("MouseMoved"))
            .expect("MouseMoved branch in monitor block");
        let forward_at = block
            .find("mouseMoved(")
            .or_else(|| block.find("mouseMoved:"))
            .expect("mouseMoved call in monitor block");
        assert!(
            mouse_type_at < forward_at,
            "the mouseMoved forward must be inside the MouseMoved branch: {block:?}"
        );

        let branch_open = block[mouse_type_at..]
            .find('{')
            .map(|index| mouse_type_at + index)
            .unwrap_or_else(|| panic!("MouseMoved branch body: {block:?}"));
        assert!(
            branch_open < forward_at,
            "the mouseMoved forward must be inside the MouseMoved branch body: {block:?}"
        );
        let branch = hover_region_after(block, branch_open, '{', '}');
        assert!(
            (branch.contains("mouseMoved(") || branch.contains("mouseMoved:"))
                && branch.contains("event"),
            "MouseMoved branch must forward the same NSEvent to gpui: {branch:?}"
        );
        assert!(
            branch.contains("return event") || branch.contains("event as *"),
            "MouseMoved branch must return the ORIGINAL event to AppKit: {branch:?}"
        );
        assert!(
            !branch.contains("null_mut"),
            "MouseMoved branch must not consume the event with null: {branch:?}"
        );

        let branch_forward_at = branch
            .find("mouseMoved(")
            .or_else(|| branch.find("mouseMoved:"))
            .expect("mouseMoved call in MouseMoved branch");
        for gating in ["convertPoint_fromView", "bounds(", "NSPointInRect"] {
            assert!(
                !branch.contains(gating),
                "MouseMoved must be forwarded to gpui unconditionally, without {gating} hit-testing: {branch:?}"
            );
        }
        let before_forward = &branch[..branch_forward_at];
        assert!(
            !before_forward.contains("if ") && !before_forward.contains("if("),
            "gpui must receive every MouseMoved event, not just a guarded subset: {branch:?}"
        );
        assert!(
            !before_forward.contains("return"),
            "the forward must precede any early return in the MouseMoved branch: {branch:?}"
        );

        let session_at = production
            .find("pub struct Session {")
            .expect("Session struct");
        let session = hover_region_after(production, session_at, '{', '}');
        let view_field = session
            .lines()
            .map(str::trim)
            .find(|line| {
                let name = line.split(':').next().unwrap_or("").trim();
                !matches!(
                    name,
                    "scroll"
                        | "text"
                        | "content"
                        | "window"
                        | "monitor"
                        | "previous_responder"
                        | "pending"
                        | "path"
                        | "saved"
                        | "warn"
                ) && line.contains("Retained<")
                    && (line.contains("NSView")
                        || line.contains("GPUIView")
                        || line.contains("AnyObject")
                        || name.contains("view")
                        || name.contains("gpu"))
            })
            .unwrap_or_else(|| {
                panic!("Session must retain the gpui view separately from scroll: {session:?}")
            });
        let view_name = view_field.split(':').next().unwrap_or("").trim();

        let open_at = production.find("pub fn open(").expect("Session::open");
        let open = hover_region_after(production, open_at, '{', '}');
        let add_scroll_at = open
            .find("addSubview(&scroll)")
            .expect("open adds the scroll view");
        let before_add = &open[..add_scroll_at];
        assert!(
            before_add.contains("subviews()") || before_add.contains("firstResponder()"),
            "capture the gpui view from content subviews or firstResponder before addSubview(&scroll): {before_add:?}"
        );
        let init_at = open.find("Ok(Self {").expect("Session initializer");
        let init = hover_region_after(open, init_at, '{', '}');
        assert!(
            init.lines().any(|line| {
                let line = line.trim();
                line.starts_with(&format!("{view_name},"))
                    || line.starts_with(&format!("{view_name}:"))
            }),
            "Session::open must store the captured gpui view in `{view_name}`: {init:?}"
        );

        let prefix = block[..forward_at]
            .trim_end()
            .trim_end_matches('.')
            .trim_end();
        let receiver_start = prefix
            .char_indices()
            .rev()
            .find(|(_, ch)| !(ch.is_alphanumeric() || *ch == '_'))
            .map(|(at, ch)| at + ch.len_utf8())
            .unwrap_or(0);
        let receiver = &prefix[receiver_start..];
        let receiver_lower = receiver.to_ascii_lowercase();
        assert!(
            !receiver_lower.contains("scroll"),
            "mouseMoved must target the stored gpui view, not the editor scroll view: {receiver:?}"
        );
        assert!(
            receiver == view_name
                || receiver_lower.contains("gpui")
                || receiver_lower.contains("gpu_view")
                || receiver_lower.contains("host_view"),
            "mouseMoved must target the stored gpui view `{view_name}`: {receiver:?}"
        );

        let drop_at = production
            .find("impl Drop for Session")
            .expect("Drop for Session");
        let drop = hover_region_after(production, drop_at, '{', '}');
        let restore_at = drop
            .find("makeFirstResponder(")
            .expect("Drop restores the previous first responder");
        let removals: Vec<usize> = drop
            .match_indices("removeMonitor(")
            .map(|(at, _)| at)
            .collect();
        assert!(
            !removals.is_empty(),
            "Drop must remove the event monitor(s): {drop:?}"
        );
        assert!(
            removals.iter().all(|at| *at < restore_at),
            "Drop must remove all event monitors before restoring the first responder: {drop:?}"
        );
    }

    #[test]
    fn dirty_tracks_text_differences() {
        assert!(!dirty("same", "same"));
        assert!(dirty("edited", "same"));
        assert!(dirty("same\n", "same"));
    }

    #[test]
    fn editing_action_maps_standard_shortcuts() {
        for (chars, action) in [
            ("v", "paste:"),
            ("V", "paste:"),
            ("c", "copy:"),
            ("C", "copy:"),
            ("x", "cut:"),
            ("X", "cut:"),
            ("a", "selectAll:"),
            ("A", "selectAll:"),
            ("z", "undo:"),
            ("Z", "undo:"),
        ] {
            assert_eq!(
                editing_action(Some(chars), true, false),
                Some(action),
                "⌘{chars} must map to {action:?} (case-insensitively)"
            );
        }
        for chars in ["z", "Z"] {
            assert_eq!(
                editing_action(Some(chars), true, true),
                Some("redo:"),
                "⇧⌘{chars} must map to redo: (case-insensitively)"
            );
        }
        assert_eq!(
            editing_action(Some("v"), false, false),
            None,
            "keys without ⌘ must stay plain typing"
        );
        assert_eq!(
            editing_action(None, true, false),
            None,
            "keyless ⌘ events have no editing action"
        );
        for chars in ["s", "S", "q", "Q"] {
            assert_eq!(
                editing_action(Some(chars), true, false),
                None,
                "⌘{chars} belongs to the viewer, not NSTextView"
            );
        }
        assert_eq!(
            editing_action(Some("s"), true, true),
            None,
            "⇧⌘S must stay viewer-owned too"
        );
        assert_eq!(
            editing_action(Some("q"), true, true),
            None,
            "⇧⌘Q must stay viewer-owned too"
        );
    }

    #[test]
    fn monitor_forwards_keys_and_edits_to_the_text_view() {
        let production = hover_production_source();

        let helper_at = production
            .find("pub fn editing_action(")
            .expect("editing_action must be a production helper above #[cfg(test)]");
        let helper_end = production[helper_at..]
            .find('{')
            .map(|at| helper_at + at)
            .expect("editing_action signature");
        assert!(
            production[helper_at..helper_end].contains("Option<&'static str>"),
            "editing_action must return Option<&'static str>: {:?}",
            &production[helper_at..helper_end]
        );

        let block = production
            .match_indices("RcBlock::new(")
            .map(|(at, _)| hover_region_after(production, at, '{', '}'))
            .find(|block| block.contains("firstResponder()") && block.contains("MouseMoved"))
            .unwrap_or_else(|| {
                panic!("the local NSEvent monitor block must check focus and handle MouseMoved: {production:?}")
            });

        let focused_at = block
            .find("firstResponder()")
            .expect("the monitor must ask the window for its first responder");
        let focus_context =
            &block[focused_at.saturating_sub(64)..(focused_at + 220).min(block.len())];
        assert!(
            focus_context.to_ascii_lowercase().contains("window"),
            "the focus check must use the window's first responder: {focus_context:?}"
        );

        let open_at = production
            .find("pub fn open(")
            .expect("Session::open");
        let open = hover_region_after(production, open_at, '{', '}');
        assert!(
            production.contains("text: Retained<NSTextView>"),
            "Session must retain the NSTextView backing the editor"
        );
        let capture_line = open
            .lines()
            .find(|line| line.contains(".clone()") && line.to_ascii_lowercase().contains("text"))
            .unwrap_or_else(|| {
                panic!("open must capture a Retained<NSTextView> clone for the monitor: {open:?}")
            });
        let text_name = capture_line
            .trim()
            .trim_start_matches("let ")
            .split(':')
            .next()
            .unwrap_or("")
            .split('=')
            .next()
            .unwrap_or("")
            .trim();
        assert!(
            !text_name.is_empty(),
            "name the captured NSTextView clone for the monitor: {capture_line:?}"
        );
        assert!(
            focus_context.contains(text_name),
            "the focus check must compare the first responder against captured NSTextView `{text_name}`: {focus_context:?}"
        );
        assert!(
            block.contains("return event"),
            "events outside the editor must pass through untouched: {block:?}"
        );

        let queue_at = block
            .find("Command::")
            .expect("the monitor must queue viewer-owned commands");
        let store_at = block
            .find("borrow_mut()")
            .or_else(|| block.find("queue("))
            .or_else(|| block.find("replace("))
            .expect("the monitor must queue the command for the gpui poll");
        assert!(
            block.contains("Command::Close"),
            "Escape must queue Command::Close: {block:?}"
        );
        assert!(
            block.contains("command_for(")
                || (block.contains("Command::Save") && block.contains("Command::Quit")),
            "⌘S/⌘Q must queue Save/Quit (via command_for or explicit arms): {block:?}"
        );
        assert!(
            focused_at < queue_at && focused_at < store_at,
            "the first-responder check must happen before queuing any command: {block:?}"
        );

        let editing_at = block
            .find("editing_action(")
            .expect("the monitor must call the editing_action helper");
        let editing_call = hover_call_from(block, editing_at);
        let editing_lower = editing_call.to_ascii_lowercase();
        assert_eq!(
            editing_call.matches(',').count(),
            2,
            "editing_action must receive chars, ⌘ and Shift: {editing_call:?}"
        );
        assert!(
            editing_lower.contains("shift"),
            "editing_action must receive the Shift flag for redo: {editing_call:?}"
        );
        assert!(
            block.to_ascii_lowercase().contains("shift"),
            "the monitor must read the Shift modifier for redo: {block:?}"
        );
        assert!(
            store_at < editing_at,
            "viewer-owned Close/Save/Quit must be queued before editing actions: {block:?}"
        );

        let send_at = block
            .find("sendAction_to_from(")
            .or_else(|| block.find("sendAction("))
            .expect("the monitor must dispatch editing selectors with NSApplication sendAction:to:from:");
        let send_call = hover_call_from(block, send_at);
        let send_args = send_call
            .split_once('(')
            .map(|(_, args)| args)
            .unwrap_or(send_call);
        let send_lower = send_args.to_ascii_lowercase();
        let block_lower = block.to_ascii_lowercase();
        assert!(
            block_lower.contains("nsapplication")
                || block_lower.contains("sharedapplication")
                || block_lower.contains("app.")
                || block_lower.contains("nsapp"),
            "editing selectors must go through NSApplication: {block:?}"
        );
        assert!(
            send_lower.contains("sel") || send_lower.contains("action") || send_lower.contains("selector"),
            "sendAction must receive the selector returned by editing_action: {send_call:?}"
        );
        assert!(
            editing_at < send_at && send_at < block.len(),
            "sendAction must be driven by editing_action: {block:?}"
        );
        let after_send = &block[send_at + send_call.len()..];
        assert!(
            after_send.contains("null_mut()"),
            "a handled editing shortcut must be consumed with null: {after_send:?}"
        );

        let keydown_at = block
            .find("keyDown(")
            .expect("remaining keyDown events must be forwarded directly to NSTextView");
        let keydown_call = hover_call_from(block, keydown_at);
        let keydown_context = &block[keydown_at.saturating_sub(96)..keydown_at + keydown_call.len()];
        assert!(
            keydown_context.contains(text_name),
            "keyDown must target the captured NSTextView `{text_name}`, not the gpui view: {keydown_context:?}"
        );
        assert!(
            !keydown_context.to_ascii_lowercase().contains("gpui"),
            "keyDown must not be sent to gpui's host view: {keydown_context:?}"
        );
        let registrations: Vec<&str> = production
            .match_indices("addLocalMonitorForEventsMatchingMask_handler(")
            .map(|(at, _)| hover_call_from(production, at))
            .collect();
        assert!(
            registrations.iter().any(|call| call.contains("KeyDown")),
            "the local monitor mask must include KeyDown: {registrations:?}"
        );
        assert!(
            send_at < keydown_at,
            "editing_action shortcuts must be consumed before keyDown forwarding: {block:?}"
        );
        let after_keydown = &block[keydown_at + keydown_call.len()..];
        assert!(
            after_keydown.contains("null_mut()"),
            "a forwarded keyDown must be consumed with null: {after_keydown:?}"
        );

        let mouse_at = block
            .find("MouseMoved")
            .expect("the monitor must still handle MouseMoved");
        assert!(
            block[mouse_at..].contains("mouseMoved(")
                && block[mouse_at..].contains("event"),
            "MouseMoved must still be forwarded to gpui with the original event: {block:?}"
        );
    }

    #[test]
    fn editor_click_caret_uses_appkit_nearest() {
        // NSTextView already snaps a click to the nearest insertion boundary; overriding
        // mouseDown: or calling setSelectedRange would duplicate (and break) that behavior.
        let production = hover_production_source();
        assert!(
            !production.contains("mouseDown:"),
            "do not override mouseDown:; AppKit places the caret at the nearest insertion boundary: {production:?}"
        );
        assert!(
            !production.contains("setSelectedRange"),
            "do not call setSelectedRange; AppKit's default click handling snaps to the nearest boundary: {production:?}"
        );
    }

    #[test]
    fn line_starts_are_utf16_offsets() {
        assert_eq!(line_starts(""), vec![0]);
        assert_eq!(line_starts("abc"), vec![0]);
        assert_eq!(line_starts("a\nb"), vec![0, 2]);
        assert_eq!(line_starts("\n"), vec![0, 1]);
        assert_eq!(line_starts("a\n"), vec![0, 2]);
        assert_eq!(line_starts("a\n\nb"), vec![0, 2, 3]);
        // `é` is one UTF-16 unit, `😀` is two; offsets must use NSString units.
        assert_eq!(line_starts("é\n😀\nx"), vec![0, 2, 5]);
        // A CRLF pair is a single break, consuming both units.
        assert_eq!(line_starts("a\r\nb\r\nc"), vec![0, 3, 6]);
        assert_eq!(line_starts("😀\r\né"), vec![0, 4]);
    }

    #[test]
    fn line_number_at_offset_is_one_based() {
        let starts = line_starts("a\nbb\nccc"); // [0, 2, 5]
        assert_eq!(line_number_at(&starts, 0), 1);
        assert_eq!(line_number_at(&starts, 1), 1);
        assert_eq!(line_number_at(&starts, 2), 2);
        assert_eq!(line_number_at(&starts, 4), 2);
        assert_eq!(line_number_at(&starts, 5), 3);
        assert_eq!(line_number_at(&starts, 999), 3, "clamp past the end");
        assert_eq!(line_number_at(&[0], 99), 1);
        assert_eq!(line_number_at(&[], 99), 1);
    }

    #[test]
    fn numbered_fragments_skip_wrapped_lines() {
        let starts = line_starts("one\ntwo\nthree"); // [0, 4, 8]
        assert_eq!(
            numbered_fragments(&starts, &[0, 1, 4, 6, 8, 12]),
            vec![(0, 1), (2, 2), (4, 3)]
        );
        assert!(numbered_fragments(&starts, &[1, 6]).is_empty());
        assert_eq!(
            numbered_fragments(&starts, &[8, 0, 4]),
            vec![(0, 3), (1, 1), (2, 2)],
            "preserve fragment order"
        );
    }

    #[test]
    fn ruler_width_grows_with_line_count() {
        let char_width = 8.;
        let two_digits = ruler_width(1, char_width);
        assert!(two_digits.is_finite() && two_digits > 2. * char_width, "two digits plus padding: {two_digits}");
        assert!(ruler_width(0, char_width).is_finite());
        assert!(ruler_width(1, 8.5).is_finite());
        assert!((ruler_width(9, char_width) - two_digits).abs() < 1e-6, "9 still fits in two digits");
        for (before, after) in [(9, 10), (99, 100), (999, 1000)] {
            assert!(
                (ruler_width(after, char_width) - ruler_width(before, char_width) - char_width)
                    .abs()
                    < 1e-6,
                "one extra digit must add one char width: {before} -> {after}"
            );
        }
        let mut previous = ruler_width(0, char_width);
        for count in 1..=1100 {
            let width = ruler_width(count, char_width);
            assert!(width.is_finite() && width >= previous, "width must not shrink at {count}");
            previous = width;
        }
    }

    #[test]
    fn editor_installs_a_plain_gutter_view() {
        let production = hover_production_source();

        // The ruler never reserved clip space in this SDK; no ruler API may remain.
        for banned in [
            "NSRulerView",
            "NSRulerOrientation",
            "setHasVerticalRuler",
            "setRulersVisible",
            "setVerticalRulerView",
            "initWithScrollView:orientation:",
            "ruleThickness",
            "drawHashMarksAndLabelsInRect",
        ] {
            assert!(
                !production.contains(banned),
                "the gutter must not use the ruler API ({banned})"
            );
        }

        let class_at = production
            .find("struct GutterView")
            .unwrap_or_else(|| panic!("define a plain NSView gutter subclass"));
        let class_start = production[..class_at]
            .rfind("define_class!")
            .unwrap_or_else(|| panic!("GutterView must use define_class!"));
        let class = hover_region_after(production, class_start, '(', ')');
        let class_compact: String = class.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            class_compact.contains("#[unsafe(super(NSView))]"),
            "GutterView must subclass NSView: {class:?}"
        );
        assert!(
            class_compact.contains("drawRect:"),
            "GutterView must override drawRect:: {class:?}"
        );
        let stored = class
            .lines()
            .find(|line| line.contains("Retained<NSTextView>"))
            .unwrap_or_else(|| panic!("GutterView must store its NSTextView: {class:?}"));
        let stored_name = stored.trim().split(':').next().unwrap_or("").trim();
        assert!(!stored_name.is_empty(), "name the stored text view: {stored:?}");

        let draw_at = class.find("drawRect:").expect("the gutter draw override");
        let draw = hover_region_after(class, draw_at, '{', '}');
        let compact: String = draw.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            compact.contains(stored_name),
            "the gutter must draw through its stored text view: {draw:?}"
        );
        for needle in ["line_starts(", "numbered_fragments(", "fragment_ruler_y("] {
            assert!(draw.contains(needle), "draw numbers with {needle:?}: {draw:?}");
        }
        for needle in ["line_number_at(", "ruler_width("] {
            assert!(production.contains(needle), "gutter code must use {needle:?}");
        }
        assert!(
            !draw.contains("fragment_rect.origin.y - inset.y")
                && !draw.contains("fragment_y - inset")
                && !draw.contains("fragment_y - textContainerOrigin"),
            "never subtract textContainerOrigin from a fragment y: {draw:?}"
        );
        for line in draw.lines() {
            let line_compact: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
            assert!(
                !(line_compact.contains("fragment")
                    && (line_compact.contains("-inset")
                        || line_compact.contains("-textContainerOrigin")
                        || line_compact.contains("-view.textContainerOrigin()"))),
                "do not subtract textContainerOrigin from a fragment y: {line:?}"
            );
        }
        assert!(
            compact.contains("drawInRect_withAttributes(")
                || compact.contains("drawAtPoint(")
                || compact.contains("drawInRect("),
            "draw the 1-based number labels: {draw:?}"
        );
        assert!(hover_is_right_aligned(&compact), "right-align numbers: {draw:?}");
        assert!(
            [
                "colorWithSRGBRed_green_blue_alpha(",
                "colorWithWhite_alpha(",
                "disabledControlTextColor(",
                "secondaryLabelColor(",
                "tertiaryLabelColor(",
            ]
            .iter()
            .any(|needle| compact.contains(needle)),
            "draw numbers in dim grey: {draw:?}"
        );
        assert!(
            compact.contains("origin.y")
                && (compact.contains("bounds()") || compact.contains("convertRect_toView(")),
            "scroll numbers by the text view's visible y: {draw:?}"
        );
        assert!(
            compact.contains("setFill(") && compact.contains("fillRect("),
            "the gutter must fill its own background: {draw:?}"
        );
        assert!(!compact.contains("NSRuler"), "no ruler drawing: {draw:?}");

        let open_at = production.find("pub fn open(").expect("Session::open");
        let open = hover_region_after(production, open_at, '{', '}');
        for needle in [
            "postsBoundsChangedNotifications(true)",
            "NSViewBoundsDidChangeNotification",
            "addObserverForName_object_queue_usingBlock",
        ] {
            assert!(open.contains(needle), "open must do {needle:?}: {open:?}");
        }

        let session_at = production.find("pub struct Session {").expect("Session struct");
        let session = hover_region_after(production, session_at, '{', '}');
        let gutter_name = hover_field_name(session, "GutterView");
        let observer_name = hover_field_name(session, "NSObjectProtocol");
        assert!(
            open.contains(&format!("content.addSubview(&{gutter_name})")),
            "the gutter must be a sibling subview of the scroll view: {open:?}"
        );
        let init = hover_region_after(
            open,
            open.find("Ok(Self {").expect("Session initializer"),
            '{',
            '}',
        );
        assert!(init.contains(observer_name), "open must store {observer_name}: {init:?}");
        assert!(init.contains(gutter_name), "open must store {gutter_name}: {init:?}");

        let observer_at = open
            .find("addObserverForName_object_queue_usingBlock")
            .expect("the clip bounds observer");
        let observer_block = hover_region_after(open, observer_at, '{', '}');
        assert!(
            observer_block.contains(gutter_name)
                && observer_block.contains("setNeedsDisplay(true)"),
            "scrolling must invalidate the gutter, not a ruler: {observer_block:?}"
        );

        let layout_at = production.find("pub fn layout(").expect("Session::layout");
        let layout = hover_region_after(production, layout_at, '{', '}');
        let frames_at = layout
            .find("editor_frames(")
            .unwrap_or_else(|| panic!("layout must split the pane with editor_frames: {layout:?}"));
        let gutter_frame_at = layout
            .find(&format!("self.{gutter_name}.setFrame("))
            .unwrap_or_else(|| panic!("layout must frame the gutter: {layout:?}"));
        let scroll_frame_at = layout
            .find("self.scroll.setFrame(")
            .unwrap_or_else(|| panic!("layout must frame the scroll view: {layout:?}"));
        assert!(
            frames_at < gutter_frame_at && gutter_frame_at < scroll_frame_at,
            "compute both frames before applying them: {layout:?}"
        );

        let drop_at = production.find("impl Drop for Session").expect("Drop for Session");
        let drop = hover_region_after(production, drop_at, '{', '}');
        let removal = drop
            .find("removeObserver")
            .expect("Drop must remove the bounds observer: {drop:?}");
        assert!(
            drop[removal..].contains(observer_name),
            "Drop must remove the retained observer: {drop:?}"
        );
    }

    #[test]
    fn editor_ruler_refreshes_on_text_and_layout() {
        let production = hover_production_source();
        let mut refresh = None;
        for (at, _) in production.match_indices("fn ") {
            let name_at = at + 3;
            let name: String = production[name_at..]
                .chars()
                .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
                .collect();
            let lowered = name.to_ascii_lowercase();
            let about_ruler = lowered.contains("ruler") || lowered.contains("gutter");
            let refresh_word = ["refresh", "update", "sync", "invalidate", "redraw"]
                .iter()
                .any(|word| lowered.contains(word));
            if about_ruler && refresh_word {
                refresh = Some((name, hover_region_after(production, at, '{', '}')));
                break;
            }
        }
        let (refresh_name, body) =
            refresh.unwrap_or_else(|| panic!("define a gutter refresh helper: {production:?}"));
        assert!(body.contains("setNeedsDisplay"), "invalidate the gutter: {body:?}");
        assert!(
            body.contains("ruler_width(")
                && (body.contains("line_starts(") || body.contains("current_text(")),
            "recompute the gutter width from the line count: {body:?}"
        );
        assert!(
            body.contains('>') || body.contains('<') || body.contains("max("),
            "only grow the gutter as digits are needed: {body:?}"
        );

        let session_at = production
            .find("pub struct Session {")
            .expect("Session struct");
        let session = hover_region_after(production, session_at, '{', '}');
        let gutter_name = hover_field_name(session, "GutterView");
        let text_name = hover_field_name(session, "Retained<NSTextView>");
        let width_at = body.find("ruler_width(").expect("width source in refresh");
        let frames_at = body
            .find("editor_frames(")
            .unwrap_or_else(|| panic!("a width change must re-split the pane: {body:?}"));
        let gutter_frame_at = body
            .find(&format!("self.{gutter_name}.setFrame("))
            .unwrap_or_else(|| panic!("refresh must resize the gutter: {body:?}"));
        let scroll_frame_at = body
            .find("self.scroll.setFrame(")
            .unwrap_or_else(|| panic!("refresh must resize the scroll view: {body:?}"));
        assert!(width_at < frames_at, "measure before re-splitting: {body:?}");
        assert!(
            frames_at < gutter_frame_at && gutter_frame_at < scroll_frame_at,
            "apply both new frames after editor_frames: {body:?}"
        );

        let (helper_name, helper) = hover_wrap_helper(production);
        let (width_name, width_line) = hover_wrap_width_from(helper);
        let helper_tile_at = helper
            .find("tile()")
            .expect("wrap-width helper must re-tile the clip");
        let source_at = helper.find(width_line).expect("wrap width source in helper");
        assert!(
            helper_tile_at < source_at,
            "a narrower scroll view must be re-tiled before measuring wrap width: {helper:?}"
        );
        let frame_at = helper
            .find(&format!("{text_name}.setFrameSize("))
            .expect("wrap-width helper must size the text view");
        assert!(
            hover_call_from(helper, frame_at).contains(width_name),
            "wrap-on frame width must come from the post-tile clip width: {helper:?}"
        );

        let growth_at = body
            .find("if width >")
            .unwrap_or_else(|| panic!("gutter width must only grow: {body:?}"));
        let growth = &body[growth_at..];
        let growth_frames_at = growth
            .find("editor_frames(")
            .or_else(|| growth.find("self.layout("))
            .unwrap_or_else(|| panic!("growth must re-frame the panes: {growth:?}"));
        let wrapped_at = growth
            .find("self.wrap")
            .unwrap_or_else(|| panic!("growth must reapply wrap only when wrapped: {growth:?}"));
        let wrapped = hover_region_after(growth, wrapped_at, '{', '}');
        let helper_call = format!("{helper_name}(");
        assert!(
            wrapped.contains(&helper_call),
            "wrapped growth branch must call {helper_name}: {growth:?}"
        );
        let reapplied_at = growth
            .find(&helper_call)
            .unwrap_or_else(|| panic!("growth must call {helper_name}: {growth:?}"));
        assert!(
            growth_frames_at < reapplied_at,
            "{helper_name} must run after the frame update that grew the gutter: {growth:?}"
        );

        let call = format!("{refresh_name}(");
        let layout_at = production.find("pub fn layout(").expect("Session::layout");
        let layout = hover_region_after(production, layout_at, '{', '}');
        assert!(layout.contains(&call), "layout must refresh the gutter: {layout:?}");
        let layout_frames_at = layout
            .find("editor_frames(")
            .expect("layout must split the pane before framing");
        let layout_gutter_at = layout
            .find(&format!("self.{gutter_name}.setFrame("))
            .expect("layout must frame the gutter");
        let layout_scroll_at = layout
            .find("self.scroll.setFrame(")
            .expect("layout must frame the scroll view");
        assert!(
            layout_frames_at < layout_gutter_at && layout_gutter_at < layout_scroll_at,
            "layout must use editor_frames for both views: {layout:?}"
        );
        let layout_wrap_at = layout.find("if self.wrap").expect("layout wrap branch");
        assert!(
            layout_scroll_at < layout_wrap_at,
            "reapply wrap width after the scroll view narrows: {layout:?}"
        );
        let layout_wrap = hover_region_after(layout, layout_wrap_at, '{', '}');
        assert!(
            layout_wrap.contains(&format!("{helper_name}(")),
            "layout's wrap branch must call {helper_name}: {layout_wrap:?}"
        );

        let toggle_at = production.find("pub fn toggle_wrap(").expect("Session::toggle_wrap");
        let toggle = hover_region_after(production, toggle_at, '{', '}');
        let helper_at = production
            .find("fn apply_wrap_width(")
            .expect("Session::apply_wrap_width");
        let wrap = hover_region_after(production, helper_at, '{', '}');
        assert!(
            toggle.contains(&call) || wrap.contains(&call),
            "wrap toggling must redraw the gutter: {toggle:?}"
        );

        // Either the text view notifies us directly, or the 90 ms editor poll does.
        let text_notification = production.contains("NSTextDidChangeNotification")
            || production.contains("didChangeText");
        let view = include_str!("view.rs");
        let view_production = view
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("test-module marker in src/view.rs");
        let poll_at = view_production
            .find("fn start_editor_poll(")
            .expect("start_editor_poll");
        let poll = hover_region_after(view_production, poll_at, '{', '}');
        let poll_command_at = view_production.find("fn poll_editor(").expect("poll_editor");
        let poll_command = hover_region_after(view_production, poll_command_at, '{', '}');
        assert!(
            text_notification
                || poll.contains(&call)
                || poll_command.contains(&call)
                || poll.contains("gutter")
                || poll_command.contains("gutter"),
            "the text-change/poll path must refresh line numbers"
        );
    }

    #[test]
    fn focus_target_maps_terminal_flag() {
        assert!(matches!(focus_target(true), FocusTarget::Terminal));
        assert!(matches!(focus_target(false), FocusTarget::Editor));
    }

    #[test]
    fn focus_change_only_on_transition() {
        assert_eq!(focus_change(None, false), Some(false));
        assert_eq!(focus_change(None, true), Some(true));
        assert_eq!(focus_change(Some(false), false), None);
        assert_eq!(focus_change(Some(true), true), None);
        assert_eq!(focus_change(Some(false), true), Some(true));
        assert_eq!(focus_change(Some(true), false), Some(false));
    }

    #[test]
    fn command_has_focus_editor_and_toggle_terminal() {
        assert_ne!(Command::FocusEditor, Command::Save);
        assert_ne!(Command::FocusEditor, Command::Close);
        assert_ne!(Command::ToggleTerminal, Command::Save);
        assert_ne!(Command::ToggleTerminal, Command::ToggleWrap);
        assert_ne!(Command::FocusEditor, Command::ToggleTerminal);
    }

    #[test]
    fn monitor_handles_ctrl_backquote_and_text_clicks() {
        let production = hover_production_source();
        let registrations: Vec<&str> = production
            .match_indices("addLocalMonitorForEventsMatchingMask_handler(")
            .map(|(at, _)| hover_call_from(production, at))
            .collect();
        let mask = registrations
            .iter()
            .find(|call| call.contains("LeftMouseDown"))
            .unwrap_or_else(|| panic!("the monitor mask must include LeftMouseDown: {registrations:?}"));
        assert!(mask.contains("KeyDown"), "keep KeyDown in the mask: {mask:?}");
        assert!(mask.contains("MouseMoved"), "keep MouseMoved in the mask: {mask:?}");

        let block = production
            .match_indices("RcBlock::new(")
            .map(|(at, _)| hover_region_after(production, at, '{', '}'))
            .find(|block| block.contains("firstResponder()") && block.contains("MouseMoved"))
            .unwrap_or_else(|| panic!("missing editor event monitor block: {production:?}"));
        assert!(production.contains("contentView()"));
        assert!(block.contains("hitTest("), "hit-test clicks in the monitor: {block:?}");
        assert!(
            block.contains("isDescendantOf("),
            "accept clicks on descendants of the editor view: {block:?}"
        );
        let mut focus_guard_at = None;
        let mut line_offset = 0;
        for line in block.lines() {
            let lower = line.to_ascii_lowercase();
            if (lower.contains("firstresponder(") || lower.contains("focused"))
                && (lower.contains("if ") || lower.contains("return "))
            {
                focus_guard_at = Some(line_offset);
                break;
            }
            line_offset += line.len() + 1;
        }
        let left_mouse_down_at = block
            .find("LeftMouseDown")
            .unwrap_or_else(|| panic!("handle LeftMouseDown in the monitor: {block:?}"));
        let focus_guard_at = focus_guard_at
            .unwrap_or_else(|| panic!("find the focused early return in the monitor: {block:?}"));
        assert!(
            left_mouse_down_at < focus_guard_at,
            "handle clicks before the focused early return: {block:?}"
        );
        let hit_at = block.find("hitTest(").unwrap();
        let click = &block[hit_at..(hit_at + 1500).min(block.len())];
        assert!(
            click.contains("Command::FocusEditor"),
            "an editor click must queue FocusEditor: {click:?}"
        );
        let focus_editor_at = click.find("Command::FocusEditor").unwrap();
        let descendant_at = click.find("isDescendantOf(").unwrap();
        let first_return_at = click.find("return").unwrap();
        assert!(
            descendant_at < focus_editor_at && focus_editor_at < first_return_at,
            "queue FocusEditor inside the hit-test branch: {click:?}"
        );
        let click_return = click[first_return_at..].lines().next().unwrap_or("");
        assert!(
            click_return.contains("return event")
                && click_return.contains("as *mut NSEvent")
                && !click_return.contains("null"),
            "clicks must be returned unchanged, not null: {click:?}"
        );

        let lower = block.to_ascii_lowercase();
        let ctrl_at = lower.find("control").unwrap_or_else(|| {
            panic!("detect the Control modifier in the monitor: {block:?}")
        });
        assert!(lower.contains("!command"), "Ctrl-` must exclude Command: {block:?}");
        assert!(lower.contains("!alt"), "Ctrl-` must exclude Option: {block:?}");
        assert!(block.contains('`'), "detect the backquote key or character: {block:?}");
        let command_for_at = block
            .find("command_for(")
            .unwrap_or_else(|| panic!("the monitor must still call command_for: {block:?}"));
        assert!(
            ctrl_at < command_for_at,
            "Ctrl-` must be detected before command_for: {block:?}"
        );
        assert!(
            block.contains("Command::ToggleTerminal"),
            "Ctrl-` must queue Command::ToggleTerminal: {block:?}"
        );
        assert!(
            block.contains("borrow_mut()") || block.contains("queue("),
            "new commands must reach the gpui poll: {block:?}"
        );
    }

    #[test]
    fn session_syncs_first_responder_on_change() {
        let production = hover_production_source();
        let session_at = production.find("pub struct Session {").expect("Session struct");
        let session = hover_region_after(production, session_at, '{', '}');
        let state_line = session
            .lines()
            .find(|line| line.contains("Cell<Option<bool>>"))
            .unwrap_or_else(|| panic!("track the last applied focus in Session: {session:?}"));
        let state = state_line.split(':').next().unwrap_or("").trim();
        assert!(!state.is_empty(), "name the last-applied focus Cell");

        let sync_at = production
            .find("fn sync_focus(")
            .expect("Session::sync_focus must be a production method");
        let sync = hover_region_after(production, sync_at, '{', '}');
        assert!(
            sync.contains(&format!("self.{state}.get()")) &&
                (sync.contains(&format!("self.{state}.set(")) ||
                    sync.contains(&format!("self.{state}.replace("))),
            "sync_focus must read and update {state}: {sync:?}"
        );
        assert!(sync.contains("focus_change("), "use focus_change: {sync:?}");
        assert!(sync.contains("focus_target("), "use focus_target: {sync:?}");
        assert!(
            sync.contains("makeFirstResponder("),
            "apply focus through makeFirstResponder: {sync:?}"
        );
        let compact: String = sync.chars().filter(|ch| !ch.is_whitespace()).collect();
        let lower = compact.to_ascii_lowercase();
        assert!(
            lower.contains("focustarget::terminal") && lower.contains("focustarget::editor"),
            "match both focus targets: {sync:?}"
        );
        assert!(
            lower.contains("gpui") && compact.contains("self.text"),
            "sync_focus must address the gpui host view and the text view: {sync:?}"
        );
    }
}
