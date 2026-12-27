//! Toolkit-independent attachment helpers: preview safety, save names, and drag state.

use std::path::{Path, PathBuf};

use catmail_core::AttachmentId;

/// Distance-squared threshold before a press on an attachment becomes a drag.
pub const DRAG_THRESHOLD_SQ: f32 = 36.0;

/// Returns whether `mime_type` may be opened by an OS preview handler. Unknown, executable,
/// markup, and document types go through the explicit Save flow instead.
pub fn can_preview(mime_type: &str) -> bool {
    let essence = mime_type
        .split([';', '+'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "text/plain"
            | "application/pdf"
            | "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/tiff"
            | "image/heic"
            | "image/heif"
    )
}

/// Returns a path in `dir` for `name`, adding ` (2)`, ` (3)`, ... before the extension when
/// earlier names exist.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|s| s.to_str());
    for n in 2..1000 {
        let candidate = match ext {
            Some(ext) => dir.join(format!("{stem} ({n}).{ext}")),
            None => dir.join(format!("{stem} ({n})")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{name}-new"))
}

/// Pointer state for an attachment chip dragged out of the reading pane.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DragState {
    pressed: Option<AttachmentId>,
    start: Option<(i32, i32)>,
    armed: bool,
    suppress_click: bool,
    generation: u64,
}

impl DragState {
    /// Records a press at `(x, y)` and starts a new gesture generation.
    pub fn press(&mut self, id: AttachmentId, x: f32, y: f32) {
        self.generation = self.generation.wrapping_add(1);
        self.pressed = Some(id);
        self.start = Some((x.round() as i32, y.round() as i32));
        self.armed = false;
        self.suppress_click = false;
    }

    /// Records pointer motion. Returning `Some((id, generation))` once when the drag
    /// threshold is crossed; the caller prepares the file and starts the drag if the
    /// gesture is still armed.
    pub fn moved(&mut self, x: f32, y: f32) -> Option<(AttachmentId, u64)> {
        if self.armed {
            return None;
        }
        let id = self.pressed?;
        let (sx, sy) = self.start?;
        let dx = x.round() as i32 - sx;
        let dy = y.round() as i32 - sy;
        if ((dx * dx + dy * dy) as f32) < DRAG_THRESHOLD_SQ {
            return None;
        }
        self.armed = true;
        self.suppress_click = true;
        Some((id, self.generation))
    }

    /// Returns whether the gesture that asked for preparation may still start a drag.
    pub fn is_armed(&self, id: AttachmentId, generation: u64) -> bool {
        self.armed && self.pressed == Some(id) && self.generation == generation
    }

    /// Marks a started drag complete, clearing the press while keeping the click
    /// suppression for the click that follows the release.
    pub fn finish_drag(&mut self) {
        self.pressed = None;
        self.start = None;
        self.armed = false;
    }

    /// Clears an active press or drag without touching click suppression.
    pub fn release(&mut self) {
        self.pressed = None;
        self.start = None;
        self.armed = false;
    }

    /// Returns and clears whether a click releasing after a drag should be ignored.
    pub fn take_suppressed_click(&mut self) -> bool {
        std::mem::take(&mut self.suppress_click)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_attachment_types_preview() {
        for mime in [
            "text/plain",
            "text/plain; charset=utf-8",
            "application/pdf",
            "image/png",
            "image/jpeg",
            "image/webp",
        ] {
            assert!(can_preview(mime), "{mime}");
        }
        for mime in [
            "application/octet-stream",
            "application/x-msdownload",
            "application/javascript",
            "text/html",
            "image/svg+xml",
            "application/zip",
        ] {
            assert!(!can_preview(mime), "{mime}");
        }
    }

    #[test]
    fn saving_all_avoids_overwriting_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            unique_path(dir.path(), "note.txt"),
            dir.path().join("note.txt")
        );
        std::fs::write(dir.path().join("note.txt"), b"old").unwrap();
        assert_eq!(
            unique_path(dir.path(), "note.txt"),
            dir.path().join("note (2).txt")
        );
        std::fs::write(dir.path().join("note (2).txt"), b"old").unwrap();
        assert_eq!(
            unique_path(dir.path(), "note.txt"),
            dir.path().join("note (3).txt")
        );
    }

    #[test]
    fn dragging_prepares_once_after_the_threshold_and_checks_the_gesture() {
        let mut state = DragState::default();
        let id = AttachmentId(7);
        state.press(id, 10.0, 10.0);
        assert_eq!(state.moved(11.0, 11.0), None, "below the threshold");
        let (triggered, generation) = state.moved(20.0, 10.0).expect("threshold crossed");
        assert_eq!(triggered, id);
        assert!(state.is_armed(id, generation));
        assert_eq!(state.moved(30.0, 10.0), None, "only once per gesture");
        assert!(state.take_suppressed_click());
        assert!(!state.take_suppressed_click());

        state.release();
        assert!(!state.is_armed(id, generation), "released before ready");
        state.press(id, 10.0, 10.0);
        assert_eq!(state.moved(20.0, 10.0).unwrap().1, generation + 1);
        state.finish_drag();
        assert!(!state.is_armed(id, generation + 1));
        assert!(
            state.take_suppressed_click(),
            "the click after the drag is suppressed"
        );
    }
}
