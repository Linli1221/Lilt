use lilt_core::TaskbarCoverGeometry;

pub const TASKBAR_LYRICS_EDGE_GAP: i32 = 8;
pub const TASKBAR_LYRICS_COVER_INSET: i32 = 6;
/// Visible margin from the taskbar edge to the album cover (`8 + 6 = 14`).
pub const TASKBAR_LYRICS_COVER_GAP: i32 = TASKBAR_LYRICS_EDGE_GAP + TASKBAR_LYRICS_COVER_INSET;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskbarInterval {
    pub start: i32,
    pub end: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskbarLyricsPlacement {
    pub parent: usize,
    pub taskbar: usize,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub dark: bool,
    pub right_aligned: bool,
}

/// Computes pure-data taskbar album cover geometry for a given DPI and taskbar height.
pub fn taskbar_cover_geometry(dpi: u32, taskbar_height_px: u32) -> TaskbarCoverGeometry {
    let dpi = dpi.max(96);
    let scale = f64::from(dpi) / 96.0;
    let size_px = (34.0 * scale)
        .min((taskbar_height_px as f64) - 4.0 * scale)
        .round()
        .max(0.0) as u32;
    let corner_radius_px = ((6.0 * scale).round() as u32).min(size_px / 2);
    let gap_px = (TASKBAR_LYRICS_COVER_GAP as f64 * scale).round().max(0.0) as u32;
    TaskbarCoverGeometry {
        size_px,
        corner_radius_px,
        gap_px,
    }
}

/// Computes the interactive child cover placement inside the taskbar lyrics parent
/// at any DPI without overlapping lyrics (`taskbarLyricsCoverPlacement`).
pub fn taskbar_lyrics_cover_placement(mut p: TaskbarLyricsPlacement) -> TaskbarLyricsPlacement {
    if p.parent == 0 || p.width <= 0 || p.height <= 0 {
        return TaskbarLyricsPlacement::default();
    }
    let scale = f64::from(p.dpi.max(96)) / 96.0;
    let size = (34.0 * scale)
        .min(f64::from(p.height) - 4.0 * scale)
        .round() as i32;
    let left = (f64::from(TASKBAR_LYRICS_COVER_INSET) * scale).round() as i32;
    if size <= 0 || left + size > p.width {
        return TaskbarLyricsPlacement::default();
    }
    if p.right_aligned {
        p.x += p.width - left - size;
    } else {
        p.x += left;
    }
    p.y += (f64::from(p.height - size) / 2.0).round() as i32;
    p.width = size;
    p.height = size;
    p
}

/// Finds the leftmost usable free gap without overlapping occupied taskbar items or safety margins.
pub fn taskbar_lyrics_free_space(
    length: i32,
    requested: i32,
    minimum: i32,
    gap: i32,
    occupied: &[TaskbarInterval],
) -> (i32, i32) {
    if length <= 0 || requested < minimum || minimum <= 0 || gap < 0 || occupied.is_empty() {
        return (0, 0);
    }
    let mut blocked = Vec::with_capacity(occupied.len());
    for item in occupied {
        if item.end <= item.start || item.end <= 0 || item.start >= length {
            continue;
        }
        blocked.push(TaskbarInterval {
            start: (item.start - gap).max(0),
            end: (item.end + gap).min(length),
        });
    }
    if blocked.is_empty() {
        return (0, 0);
    }
    blocked.sort_by_key(|b| b.start);

    let mut cursor = gap;
    for item in &blocked {
        let width = requested.min(item.start - cursor);
        if width >= minimum {
            return (cursor, width);
        }
        cursor = cursor.max(item.end);
    }
    let width = requested.min(length - gap - cursor);
    if width >= minimum {
        return (cursor, width);
    }
    (0, 0)
}

/// Mirrors the taskbar to pick the rightmost usable gap beside the notification area.
pub fn taskbar_lyrics_free_space_right(
    length: i32,
    requested: i32,
    minimum: i32,
    gap: i32,
    occupied: &[TaskbarInterval],
) -> (i32, i32) {
    let mirrored: Vec<TaskbarInterval> = occupied
        .iter()
        .map(|item| TaskbarInterval {
            start: length - item.end,
            end: length - item.start,
        })
        .collect();
    let (x, width) = taskbar_lyrics_free_space(length, requested, minimum, gap, &mirrored);
    if width == 0 {
        return (0, 0);
    }
    (length - x - width, width)
}

/// Centered taskbars stay strictly on the left side; left-aligned taskbars anchor
/// beside the right notification area so opening/closing apps does not bounce lyrics.
pub fn taskbar_lyrics_placement_space(
    length: i32,
    requested: i32,
    minimum: i32,
    gap: i32,
    occupied: &[TaskbarInterval],
    left_taskbar: bool,
) -> (i32, i32) {
    if left_taskbar {
        let (x, width) = taskbar_lyrics_free_space_right(length, requested, minimum, gap, occupied);
        if width == 0 || x + width <= length / 2 {
            return (0, 0);
        }
        return (x, width);
    }
    let (x, width) = taskbar_lyrics_free_space(length, requested, minimum, gap, occupied);
    if width == 0 || x >= length / 2 {
        return (0, 0);
    }
    (x, width)
}
