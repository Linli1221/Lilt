pub const TASKBAR_LYRICS_EDGE_GAP: i32 = 8;
pub const TASKBAR_LYRICS_COVER_INSET: i32 = 6;
pub const TASKBAR_LYRICS_COVER_GAP: i32 = TASKBAR_LYRICS_EDGE_GAP + TASKBAR_LYRICS_COVER_INSET;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskbarInterval {
    pub start: i32,
    pub end: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskbarPlacement {
    pub parent: isize,
    pub taskbar: isize,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub dark: bool,
    pub right_aligned: bool,
}

/// Finds a real gap without moving Explorer's buttons. Empty occupancy returns `(0, 0)`.
/// Mirrors `taskbarLyricsFreeSpace` in `internal/app/taskbar_lyrics_layout.go`.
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
    blocked.sort_by_key(|it| it.start);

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

/// Right-anchored placement mirrors the taskbar so the same scan picks the
/// rightmost usable gap beside the notification area, then mirrors it back.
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

/// Centered taskbars strictly stay on the left side and hide when it fills up;
/// left-aligned taskbars anchor beside the right notification area so opening
/// and closing apps does not bounce the lyrics across the taskbar.
pub fn taskbar_lyrics_placement_space(
    length: i32,
    requested: i32,
    minimum: i32,
    gap: i32,
    occupied: &[TaskbarInterval],
    left_taskbar: bool,
) -> (i32, i32) {
    if left_taskbar {
        let (x, width) =
            taskbar_lyrics_free_space_right(length, requested, minimum, gap, occupied);
        if width == 0 || x + width <= length / 2 {
            return (0, 0);
        }
        (x, width)
    } else {
        let (x, width) = taskbar_lyrics_free_space(length, requested, minimum, gap, occupied);
        if width == 0 || x >= length / 2 {
            return (0, 0);
        }
        (x, width)
    }
}

/// Computes the interactive cover child placement in parent-client physical pixels.
/// Mirrors `taskbarLyricsCoverPlacement` in `internal/app/taskbar_lyrics_cover_geometry.go`.
pub fn taskbar_lyrics_cover_placement(mut p: TaskbarPlacement) -> TaskbarPlacement {
    if p.parent == 0 || p.width <= 0 || p.height <= 0 {
        return TaskbarPlacement::default();
    }
    let scale = p.dpi.max(96) as f64 / 96.0;
    let size = (34.0 * scale).min(p.height as f64 - 4.0 * scale).round() as i32;
    let left = (TASKBAR_LYRICS_COVER_INSET as f64 * scale).round() as i32;
    if size <= 0 || left + size > p.width {
        return TaskbarPlacement::default();
    }
    if p.right_aligned {
        p.x += p.width - left - size;
    } else {
        p.x += left;
    }
    p.y += ((p.height - size) as f64 / 2.0).round() as i32;
    p.width = size;
    p.height = size;
    p
}

pub fn taskbar_inline_cover_size(height: f32) -> f32 {
    34.0f32.min((height - 4.0).max(1.0))
}

pub fn taskbar_lyric_offset(width: f32, available: f32, progress_x: f32) -> f32 {
    if width <= available {
        return 0.0;
    }
    -(width - available).min((progress_x - available * 0.55).max(0.0))
}

pub fn taskbar_lyric_draw_x(
    x: f32,
    available: f32,
    width: f32,
    progress_x: f32,
    right_aligned: bool,
) -> f32 {
    if width <= available {
        if right_aligned {
            return x + available - width;
        }
        return x;
    }
    x + taskbar_lyric_offset(width, available, progress_x)
}

pub fn taskbar_lyric_single_line(text: &str) -> String {
    text.replace("\r\n", " ")
        .replace(['\r', '\n', '\t'], " ")
}
