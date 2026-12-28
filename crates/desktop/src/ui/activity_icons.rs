use std::f32::consts::TAU;
use std::sync::OnceLock;

use rune::shape::LineCap;
use rune::{Color, El, Path, Shape, el};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActivityIcon {
    Model,
    Instructions,
    PanelP13,
    StepsSummary,
    Thinking,
    Command,
    ReadFile,
    EditFile,
    WebSearch,
    AskUser,
    LocalSearch,
    ReadSkill,
    Subagent,
    Todo,
    Mcp,
    Compaction,
    OtherTool,
}

const BLINK_SEC: f32 = 1.68;
const THINK_SEC: f32 = 0.72;
const MCP_SEC: f32 = 0.96;
const TOOL_SEC: f32 = 0.48;
const CYCLE_SEC: f32 = 1.44;

fn ease_in_out(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    if u < 0.5 {
        2.0 * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powi(2) * 0.5
    }
}

fn ease_out(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    1.0 - (1.0 - u).powi(3)
}

fn stroke_w(size: f32, base: f32) -> f32 {
    (base * size / 24.0).max(0.95)
}

fn cached_path(cell: &'static OnceLock<Path>, svg: &'static str) -> &'static Path {
    cell.get_or_init(|| Path::from_svg(svg))
}

fn push_path(mut shape: Shape, path: &Path, w: f32, color: Color) -> Shape {
    for sub in &path.subpaths {
        if sub.points.len() >= 2 {
            shape = shape.stroke_with(sub.points.clone(), sub.closed, w, LineCap::Round, color);
        }
    }
    shape
}

fn push_path_transformed(
    mut shape: Shape,
    path: &Path,
    w: f32,
    color: Color,
    map: impl Fn([f32; 2]) -> [f32; 2],
) -> Shape {
    for sub in &path.subpaths {
        if sub.points.len() >= 2 {
            let pts: Vec<[f32; 2]> = sub.points.iter().map(|&p| map(p)).collect();
            shape = shape.stroke_with(pts, sub.closed, w, LineCap::Round, color);
        }
    }
    shape
}

fn rotate_about(p: [f32; 2], pivot: [f32; 2], angle_rad: f32) -> [f32; 2] {
    let (s, c) = angle_rad.sin_cos();
    let dx = p[0] - pivot[0];
    let dy = p[1] - pivot[1];
    [pivot[0] + dx * c - dy * s, pivot[1] + dx * s + dy * c]
}

fn scale_about(p: [f32; 2], pivot: [f32; 2], sx: f32, sy: f32) -> [f32; 2] {
    [
        pivot[0] + (p[0] - pivot[0]) * sx,
        pivot[1] + (p[1] - pivot[1]) * sy,
    ]
}

fn slice_polyline(points: &[[f32; 2]], closed: bool, start_t: f32, end_t: f32) -> Vec<[f32; 2]> {
    if points.len() < 2 {
        return Vec::new();
    }
    let mut poly: Vec<[f32; 2]> = points.to_vec();
    if closed && poly.first() != poly.last() {
        poly.push(poly[0]);
    }
    let mut cum = Vec::with_capacity(poly.len());
    cum.push(0.0_f32);
    let mut total = 0.0_f32;
    for pair in poly.windows(2) {
        let dx = pair[1][0] - pair[0][0];
        let dy = pair[1][1] - pair[0][1];
        total += (dx * dx + dy * dy).sqrt();
        cum.push(total);
    }
    if total <= 1e-4 {
        return Vec::new();
    }

    let sample = |dist: f32| -> [f32; 2] {
        let d = dist.clamp(0.0, total);
        let idx = cum.partition_point(|&c| c < d).saturating_sub(1).min(poly.len() - 2);
        let seg_len = (cum[idx + 1] - cum[idx]).max(1e-5);
        let f = ((d - cum[idx]) / seg_len).clamp(0.0, 1.0);
        [
            poly[idx][0] + (poly[idx + 1][0] - poly[idx][0]) * f,
            poly[idx][1] + (poly[idx + 1][1] - poly[idx][1]) * f,
        ]
    };

    let sample_range = |t0: f32, t1: f32, out: &mut Vec<[f32; 2]>| {
        let a = t0.clamp(0.0, 1.0) * total;
        let b = t1.clamp(0.0, 1.0) * total;
        if b <= a + 1e-4 {
            return;
        }
        out.push(sample(a));
        for (i, &c) in cum.iter().enumerate() {
            if c > a && c < b {
                out.push(poly[i]);
            }
        }
        out.push(sample(b));
    };

    let mut out = Vec::new();
    if closed {
        let span = (end_t - start_t).clamp(0.0, 1.0);
        let s = start_t.rem_euclid(1.0);
        let e = s + span;
        if e <= 1.0 {
            sample_range(s, e, &mut out);
        } else {
            sample_range(s, 1.0, &mut out);
            sample_range(0.0, e - 1.0, &mut out);
        }
    } else if end_t <= 1.0 {
        sample_range(start_t, end_t, &mut out);
    } else {
        sample_range(start_t, 1.0, &mut out);
    }
    out
}

fn push_dot(shape: Shape, c: [f32; 2], r: f32, color: Color) -> Shape {
    shape.segment([c[0] - 0.01, c[1]], [c[0] + 0.01, c[1]], r * 2.0, LineCap::Round, color)
}

pub(super) const HOVER_SEC: f32 = 0.85;

pub(super) fn hover_icon(kind: ActivityIcon, size: f32, color: Color, progress: f32) -> El {
    let period = match kind {
        ActivityIcon::WebSearch | ActivityIcon::LocalSearch => {
            return search_hover_icon(size, color, progress);
        }
        ActivityIcon::Model | ActivityIcon::Instructions => HOVER_SEC,
        ActivityIcon::Thinking => THINK_SEC,
        ActivityIcon::Subagent => BLINK_SEC,
        ActivityIcon::Mcp => MCP_SEC,
        ActivityIcon::OtherTool => TOOL_SEC,
        _ => CYCLE_SEC,
    };
    render_activity_icon(kind, size, color, progress < 1.0, progress * period)
}

pub fn render_activity_icon(kind: ActivityIcon, size: f32, color: Color, running: bool, time_sec: f32) -> El {
    let w = stroke_w(size, 1.85);
    let shape = match kind {
        ActivityIcon::Model | ActivityIcon::Instructions => {
            let progress = if running {
                super::motion::ease_css_in_out(f64::from(time_sec) / (0.78 * 0.9))
            } else {
                1.0
            };
            build_setting_icon(kind, stroke_w(size, 1.65), color, progress)
        }
        ActivityIcon::PanelP13 => build_panel_p13(w, color, time_sec),
        ActivityIcon::StepsSummary => build_steps_summary(w, color, running, time_sec),
        ActivityIcon::Thinking => build_thinking(w, color, running, time_sec),
        ActivityIcon::Command => build_command(w, color, running, time_sec),
        ActivityIcon::ReadFile => build_read_file(w, color, running, time_sec),
        ActivityIcon::EditFile => build_edit_file(w, color, running, time_sec),
        ActivityIcon::WebSearch | ActivityIcon::LocalSearch => {
            build_local_search(w, color, running, time_sec)
        }
        ActivityIcon::AskUser => build_ask_user(w, color, running, time_sec),
        ActivityIcon::ReadSkill => build_read_skill(w, color, running, time_sec),
        ActivityIcon::Subagent => build_subagent(w, color, running, time_sec),
        ActivityIcon::Todo => build_todo(w, color, running, time_sec),
        ActivityIcon::Mcp => build_mcp(w, color, running, time_sec),
        ActivityIcon::Compaction => build_compaction(w, color, running, time_sec),
        ActivityIcon::OtherTool => build_other_tool(w, color, running, time_sec),
    };
    el().size(size, size).shape(shape.view_box(24.0, 24.0))
}

fn build_setting_icon(kind: ActivityIcon, w: f32, color: Color, progress: f32) -> Shape {
    static CUBE: OnceLock<Path> = OnceLock::new();
    static PAGE: OnceLock<Path> = OnceLock::new();
    static EDGES: OnceLock<Path> = OnceLock::new();
    static LINES: OnceLock<Path> = OnceLock::new();
    let (outline, detail) = if kind == ActivityIcon::Model {
        (
            cached_path(&CUBE, "M12 2L21 7V17L12 22L3 17V7Z"),
            cached_path(&EDGES, "M3 7l9 5 9-5M12 12v10"),
        )
    } else {
        (
            cached_path(&PAGE, "M14 2.5H6a2 2 0 0 0-2 2v15a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-11ZM14 2.5v6h6"),
            cached_path(&LINES, "M8 12h8m-8 4h5"),
        )
    };
    let mut shape = push_path(Shape::new(), outline, w, color);
    if progress >= 1.0 {
        return push_path(shape, detail, w, color);
    }
    // SVG dash offsets use the whole path length and restart at each move.
    let length = |points: &[[f32; 2]]| {
        points.windows(2).map(|p| (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1])).sum::<f32>()
    };
    let drawn = progress * detail.subpaths.iter().map(|sub| length(&sub.points)).sum::<f32>();
    for sub in &detail.subpaths {
        let segment = slice_polyline(&sub.points, false, 0.0, drawn / length(&sub.points));
        if segment.len() >= 2 {
            shape = shape.stroke_with(segment, false, w, LineCap::Round, color);
        }
    }
    shape
}

fn build_panel_p13(w: f32, color: Color, progress: f32) -> Shape {
    static BACK: OnceLock<Path> = OnceLock::new();
    static FRONT: OnceLock<Path> = OnceLock::new();
    let back = cached_path(&BACK, "M6 16H4Q2 16 2 14V5Q2 3 4 3H16Q18 3 18 5V7");
    let front = cached_path(&FRONT, "M8 8H20Q22 8 22 10V19Q22 21 20 21H8Q6 21 6 19V10Q6 8 8 8Z");

    let p = progress.clamp(0.0, 1.0);
    let active = p > 0.001 && p < 0.999;
    let peek = if active {
        (p * std::f32::consts::PI).sin().powf(1.3)
    } else {
        0.0
    };
    let dx = -1.7 * peek;
    let dy = -1.4 * peek;

    let mut s = Shape::new();
    s = push_path_transformed(s, back, w, color.alpha(0.72 + 0.28 * peek), |pt| [pt[0] + dx, pt[1] + dy]);
    s = push_path(s, front, w, color);

    let l1_draw = if !active {
        1.0
    } else if p < 0.18 {
        1.0 - ease_out(p / 0.18)
    } else if p < 0.60 {
        ease_out((p - 0.18) / 0.42)
    } else {
        1.0
    };
    let l2_draw = if !active {
        1.0
    } else if p < 0.28 {
        1.0 - ease_out(p / 0.28)
    } else if p < 0.78 {
        ease_out((p - 0.28) / 0.50)
    } else {
        1.0
    };
    if l1_draw > 0.04 {
        s = s.segment([10.0, 13.0], [10.0 + 8.0 * l1_draw, 13.0], w, LineCap::Round, color);
    }
    if l2_draw > 0.04 {
        s = s.segment([10.0, 16.0], [10.0 + 5.0 * l2_draw, 16.0], w, LineCap::Round, color);
    }
    s
}

#[expect(clippy::cast_precision_loss, reason = "small loop indices fit exactly in f32")]
fn build_steps_summary(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static FRAME: OnceLock<Path> = OnceLock::new();
    let frame =
        cached_path(&FRAME, "M6 3.5H18Q21 3.5 21 6.5V17.5Q21 20.5 18 20.5H6Q3 20.5 3 17.5V6.5Q3 3.5 6 3.5Z");
    let mut s = push_path(Shape::new(), frame, w, color);
    if !running {
        return s
            .segment([7.0, 8.0], [17.0, 8.0], w, LineCap::Round, color)
            .segment([7.0, 12.0], [17.0, 12.0], w, LineCap::Round, color)
            .segment([7.0, 16.0], [13.0, 16.0], w, LineCap::Round, color);
    }
    let phase = (time_sec / 0.96).fract();
    let widths = [10.0_f32, 7.5, 10.0, 6.0, 9.0];
    let pitch = 4.0_f32;
    let total_span = pitch * widths.len() as f32;
    for (i, &len) in widths.iter().enumerate() {
        let raw_y = 6.0 + (i as f32 * pitch - phase * total_span).rem_euclid(total_span);
        if (6.5..=17.5).contains(&raw_y) {
            let fade_top = ((raw_y - 6.5) / 1.8).clamp(0.0, 1.0);
            let fade_bot = ((17.5 - raw_y) / 1.8).clamp(0.0, 1.0);
            let alpha = fade_top.min(fade_bot);
            s = s.segment([7.0, raw_y], [7.0 + len, raw_y], w, LineCap::Round, color.alpha(alpha));
        }
    }
    s
}

fn build_thinking(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static LOOP: OnceLock<Path> = OnceLock::new();
    let path = cached_path(
        &LOOP,
        "M12 12C9.5 7 3.5 7 3.5 12C3.5 17 9.5 17 12 12C14.5 7 20.5 7 20.5 12C20.5 17 14.5 17 12 12Z",
    );
    if !running {
        return push_path(Shape::new(), path, w, color);
    }
    let mut s = push_path(Shape::new(), path, w * 0.92, color.alpha(0.28));
    let head = (time_sec / THINK_SEC).fract();
    let tail_len = 0.34;
    if let Some(sub) = path.subpaths.first() {
        let seg_tail = slice_polyline(&sub.points, true, head, head + tail_len);
        if seg_tail.len() >= 2 {
            s = s.stroke_with(seg_tail, false, w * 1.06, LineCap::Round, color.alpha(0.55));
        }
        let seg_head = slice_polyline(&sub.points, true, head + 0.14, head + tail_len);
        if seg_head.len() >= 2 {
            s = s.stroke_with(seg_head, false, w * 1.15, LineCap::Round, color);
        }
    }
    s
}

#[expect(clippy::cast_precision_loss, reason = "small loop indices fit exactly in f32")]
fn build_command(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static BOX: OnceLock<Path> = OnceLock::new();
    let frame =
        cached_path(&BOX, "M5 3.5H19Q22 3.5 22 6.5V17.5Q22 20.5 19 20.5H5Q2 20.5 2 17.5V6.5Q2 3.5 5 3.5Z");
    let mut s = push_path(Shape::new(), frame, w, color);
    if !running {
        return s
            .stroke_with(vec![[6.8, 8.6], [10.4, 12.0], [6.8, 15.4]], false, w, LineCap::Round, color)
            .segment([12.8, 15.4], [17.2, 15.4], w, LineCap::Round, color);
    }
    let t = (time_sec / CYCLE_SEC).fract();
    let widths = [10.2_f32, 6.4, 9.2, 7.6];
    let pitch = 4.6_f32;
    let span = pitch * widths.len() as f32;
    let scroll = (t * 1.5).fract() * span;
    for (i, &len) in widths.iter().enumerate() {
        let y = 6.4 + (i as f32 * pitch - scroll).rem_euclid(span);
        if (7.2..=16.8).contains(&y) {
            let a = ((y - 7.2) / 2.0).clamp(0.0, 1.0).min(((16.8 - y) / 2.0).clamp(0.0, 1.0));
            s = s.segment([6.2, y], [6.2 + len, y], w * 0.92, LineCap::Round, color.alpha(a));
        }
    }
    s
}

#[expect(clippy::cast_precision_loss, reason = "small loop indices fit exactly in f32")]
fn build_read_file(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static BOOK: OnceLock<Path> = OnceLock::new();
    let book = cached_path(&BOOK, "M12 6Q7 3 2 5V19Q7 17 12 20Q17 17 22 19V5Q17 3 12 6V20");
    let mut s = push_path(Shape::new(), book, w, color);
    if !running {
        return s;
    }
    for k in 0..2 {
        let p = ((time_sec / 0.56) + k as f32 * 0.5).fract();
        let angle = ease_in_out(p) * std::f32::consts::PI;
        let cos_a = angle.cos();
        let lift = angle.sin();
        let top_x = 12.0 + 7.5 * cos_a;
        let top_y = 5.4 - 2.6 * lift;
        let bot_x = 12.0 + 7.5 * cos_a;
        let bot_y = 18.8 - 1.8 * lift;
        let alpha = (lift * 1.45).clamp(0.0, 1.0);
        if alpha > 0.08 {
            s = s.stroke_with(
                vec![[12.0, 6.0], [top_x, top_y], [bot_x, bot_y], [12.0, 20.0]],
                false,
                w * 0.9,
                LineCap::Round,
                color.alpha(alpha * 0.9),
            );
        }
    }
    s
}

fn build_edit_file(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static PENCIL: OnceLock<Path> = OnceLock::new();
    let pencil = cached_path(&PENCIL, "M3 21L4 16L17 3Q18 2 19 3L21 5Q22 6 21 7L8 20Z M14 6L18 10");
    if !running {
        return push_path(Shape::new(), pencil, w, color);
    }
    let t = (time_sec / CYCLE_SEC).fract();
    let (dx, dy, stroke1, stroke2) = if t < 0.42 {
        let u = ease_in_out(t / 0.42);
        let wobble = (u * TAU * 2.0).sin() * 0.55;
        (u * 6.5, wobble - 1.2, u, 0.0)
    } else if t < 0.54 {
        let u = ease_out((t - 0.42) / 0.12);
        (6.5 * (1.0 - u), -1.2 + u * 1.4, 1.0, 0.0)
    } else if t < 0.88 {
        let u = ease_in_out((t - 0.54) / 0.34);
        let wobble = (u * TAU * 1.5).sin() * 0.45;
        (u * 5.2, 0.2 + wobble, 1.0, u)
    } else {
        let u = ease_out((t - 0.88) / 0.12);
        (5.2 * (1.0 - u), 0.2 * (1.0 - u), 1.0 - u, 1.0 - u)
    };

    let mut s = Shape::new();
    if stroke1 > 0.03 {
        s = s.segment([3.0, 19.8], [3.0 + 7.2 * stroke1, 19.8], w * 0.85, LineCap::Round, color.alpha(0.65));
    }
    if stroke2 > 0.03 {
        s = s.segment([3.0, 21.8], [3.0 + 5.6 * stroke2, 21.8], w * 0.85, LineCap::Round, color.alpha(0.65));
    }
    push_path_transformed(s, pencil, w, color, |pt| {
        let p = scale_about(pt, [12.0, 12.0], 0.86, 0.86);
        [p[0] + dx - 0.8, p[1] + dy - 0.8]
    })
}

fn build_ask_user(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static CIRCLE: OnceLock<Path> = OnceLock::new();
    static QMARK: OnceLock<Path> = OnceLock::new();
    let circle = cached_path(&CIRCLE, "M12 2.5a9.5 9.5 0 1 1 0 19a9.5 9.5 0 1 1 0-19");
    let qmark = cached_path(&QMARK, "M9 9C9 5 16 5 15 9Q15 10 12 12V13");
    if !running {
        let s = push_path(Shape::new(), circle, w, color);
        let s = push_path(s, qmark, w, color);
        return push_dot(s, [12.0, 17.0], w * 0.52, color);
    }
    let t = (time_sec / CYCLE_SEC).fract();
    let tilt = (t * TAU).sin() * 0.11;
    let mut s = push_path(Shape::new(), circle, w, color);
    let draw = if t < 0.52 { ease_out(t / 0.52) } else { 1.0 };
    if let Some(sub) = qmark.subpaths.first() {
        let seg: Vec<[f32; 2]> = slice_polyline(&sub.points, false, 0.0, draw)
            .into_iter()
            .map(|pt| rotate_about(pt, [12.0, 12.0], tilt))
            .collect();
        if seg.len() >= 2 {
            s = s.stroke_with(seg, false, w, LineCap::Round, color);
        }
    }
    let dot_pop = if t > 0.48 {
        let u = ((t - 0.48) / 0.24).clamp(0.0, 1.0);
        ease_out(u) * (1.0 + 0.35 * (u * std::f32::consts::PI).sin())
    } else {
        0.25
    };
    let dot_pos = rotate_about([12.0, 17.0], [12.0, 12.0], tilt);
    push_dot(s, dot_pos, w * 0.52 * dot_pop, color)
}

fn search_lens() -> &'static Path {
    static LENS: OnceLock<Path> = OnceLock::new();
    cached_path(&LENS, "M10 3a7 7 0 1 1 0 14a7 7 0 1 1 0-14M15 15l6 6")
}

pub(super) fn search_hover_icon(size: f32, color: Color, progress: f32) -> El {
    let angle = progress * TAU * 1.5;
    let radius = 2.2 * (progress * std::f32::consts::PI).sin();
    let shape = push_path_transformed(Shape::new(), search_lens(), stroke_w(size, 1.85), color, |p| {
        [p[0] + angle.cos() * radius, p[1] + angle.sin() * radius]
    });
    el().size(size, size).shape(shape.view_box(24.0, 24.0))
}

fn build_local_search(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    let lens = search_lens();
    if !running {
        return push_path(Shape::new(), lens, w, color);
    }
    let t = (time_sec / CYCLE_SEC).fract();
    let (dx, dy, check_alpha) = if t < 0.72 {
        let u = t / 0.72;
        let ang = u * TAU * 1.5;
        let r = 2.2 * (1.0 - 0.35 * u);
        (ang.cos() * r, ang.sin() * r, 0.0)
    } else {
        let u = (t - 0.72) / 0.28;
        (0.0, 0.0, (u * std::f32::consts::PI).sin())
    };
    let mut s = push_path_transformed(Shape::new(), lens, w, color, |pt| {
        let p = scale_about(pt, [11.5, 11.5], 0.88, 0.88);
        [p[0] + dx, p[1] + dy]
    });
    if check_alpha > 0.08 {
        s = s.stroke_with(
            vec![[7.4, 10.2], [9.4, 12.2], [13.0, 8.2]],
            false,
            w * 0.9,
            LineCap::Round,
            color.alpha(check_alpha),
        );
    }
    s
}

fn build_read_skill(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static WAND: OnceLock<Path> = OnceLock::new();
    let wand = cached_path(&WAND, "M5 21L17 9L14 6L2 18ZM10 10L13 13");
    let t = if running {
        (time_sec / CYCLE_SEC).fract()
    } else {
        0.0
    };
    let flick = if running {
        (t * TAU * 2.0).sin() * 0.14
    } else {
        0.0
    };
    let mut s =
        push_path_transformed(Shape::new(), wand, w, color, |pt| rotate_about(pt, [6.0, 18.0], flick));

    let draw_star = |mut sh: Shape, center: [f32; 2], r: f32, phase: f32| -> Shape {
        let (scale, rot, alpha) = if running {
            let p = (t + phase).fract();
            let pulse = 0.45 + 0.65 * (p * TAU).sin().abs();
            (pulse, p * TAU * 0.5, 0.35 + 0.65 * pulse)
        } else {
            (1.0, 0.0, 1.0)
        };
        let rr = r * scale;
        let a1 = rotate_about([center[0], center[1] - rr], center, rot);
        let a2 = rotate_about([center[0], center[1] + rr], center, rot);
        let b1 = rotate_about([center[0] - rr, center[1]], center, rot);
        let b2 = rotate_about([center[0] + rr, center[1]], center, rot);
        sh = sh.segment(a1, a2, w * 0.88, LineCap::Round, color.alpha(alpha));
        sh.segment(b1, b2, w * 0.88, LineCap::Round, color.alpha(alpha))
    };
    s = draw_star(s, [19.0, 5.0], 3.0, 0.0);
    draw_star(s, [18.0, 17.0], 2.1, 0.38)
}

fn build_subagent(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static HEAD: OnceLock<Path> = OnceLock::new();
    let head = cached_path(&HEAD, "M9 3H12V6 M7 6H17Q21 6 21 10V17Q21 21 17 21H7Q3 21 3 17V10Q3 6 7 6Z");
    let blink = if running {
        (0.5 - 0.5 * (TAU * time_sec / BLINK_SEC).cos()).powi(10)
    } else {
        0.0
    };
    let half = (1.75 * (1.0 - blink)).max(0.08);
    let mut shape = push_path(Shape::new(), head, w, color);
    for x in [9.0, 15.0] {
        shape = shape.segment([x, 13.5 - half], [x, 13.5 + half], w * 1.2, LineCap::Round, color);
    }
    shape
}

#[expect(clippy::cast_precision_loss, reason = "small loop indices fit exactly in f32")]
fn build_todo(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    let mut s = Shape::new()
        .segment([11.0, 6.0], [21.0, 6.0], w, LineCap::Round, color)
        .segment([11.0, 12.0], [21.0, 12.0], w, LineCap::Round, color)
        .segment([11.0, 18.0], [21.0, 18.0], w, LineCap::Round, color);
    let checks = [
        [[2.2, 6.0], [4.2, 8.0], [7.4, 4.2]],
        [[2.2, 12.0], [4.2, 14.0], [7.4, 10.2]],
        [[2.2, 18.0], [4.2, 20.0], [7.4, 16.2]],
    ];
    let t = (time_sec / CYCLE_SEC).fract();
    for (idx, pts) in checks.iter().enumerate() {
        let draw = if !running {
            1.0
        } else {
            let start = idx as f32 * 0.24;
            if t < start {
                0.0
            } else if t < start + 0.22 {
                ease_out((t - start) / 0.22)
            } else if t > 0.90 {
                1.0 - (t - 0.90) / 0.10
            } else {
                1.0
            }
        };
        if draw > 0.05 {
            let seg = slice_polyline(pts, false, 0.0, draw);
            if seg.len() >= 2 {
                s = s.stroke_with(seg, false, w, LineCap::Round, color);
            }
        } else if running {
            s = push_dot(s, [4.6, pts[0][1]], w * 0.35, color.alpha(0.32));
        }
    }
    s
}

fn build_mcp(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static NODES: OnceLock<Path> = OnceLock::new();
    let nodes = cached_path(
        &NODES,
        "M5 9a3 3 0 1 1 0 6a3 3 0 1 1 0-6 M19 2a3 3 0 1 1 0 6a3 3 0 1 1 0-6 M19 16a3 3 0 1 1 0 6a3 3 0 1 1 0-6",
    );
    let mut s = push_path(Shape::new(), nodes, w, color);
    let link_alpha = if running { 0.42 } else { 1.0 };
    s = s
        .segment([7.6, 10.6], [16.4, 6.2], w * 0.92, LineCap::Round, color.alpha(link_alpha))
        .segment([7.6, 13.4], [16.4, 17.8], w * 0.92, LineCap::Round, color.alpha(link_alpha));
    if !running {
        return s;
    }
    let t = (time_sec / MCP_SEC).fract();
    let p1 = ease_in_out(t);
    let x1 = 7.6 + (16.4 - 7.6) * p1;
    let y1 = 10.6 + (6.2 - 10.6) * p1;
    let p2 = ease_in_out((t + 0.5).fract());
    let x2 = 16.4 + (7.6 - 16.4) * p2;
    let y2 = 17.8 + (13.4 - 17.8) * p2;
    s = push_dot(s, [x1, y1], w * 0.72, color);
    push_dot(s, [x2, y2], w * 0.72, color)
}

#[expect(clippy::cast_precision_loss, reason = "small loop indices fit exactly in f32")]
fn build_compaction(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    let mut s = Shape::new()
        .stroke_with(vec![[7.4, 4.5], [4.0, 4.5], [4.0, 19.5], [7.4, 19.5]], false, w, LineCap::Round, color)
        .stroke_with(
            vec![[16.6, 4.5], [20.0, 4.5], [20.0, 19.5], [16.6, 19.5]],
            false,
            w,
            LineCap::Round,
            color,
        );
    if !running {
        return s.segment([8.4, 9.8], [15.6, 9.8], w * 0.92, LineCap::Round, color).segment(
            [9.4, 14.2],
            [14.6, 14.2],
            w * 0.92,
            LineCap::Round,
            color,
        );
    }
    let t = (time_sec / CYCLE_SEC).fract();
    let widths = [7.4_f32, 4.8, 6.8, 5.4];
    let pitch = 4.6_f32;
    let span = pitch * widths.len() as f32;
    let scroll = (t * 1.5).fract() * span;
    for (i, &len) in widths.iter().enumerate() {
        let y = 6.2 + (i as f32 * pitch - scroll).rem_euclid(span);
        if (7.0..=17.0).contains(&y) {
            let a = ((y - 7.0) / 2.0).clamp(0.0, 1.0).min(((17.0 - y) / 2.0).clamp(0.0, 1.0));
            let half = len * 0.5;
            s = s.segment([12.0 - half, y], [12.0 + half, y], w * 0.92, LineCap::Round, color.alpha(a));
        }
    }
    s
}

fn build_other_tool(w: f32, color: Color, running: bool, time_sec: f32) -> Shape {
    static HEX: OnceLock<Path> = OnceLock::new();
    static HOLE: OnceLock<Path> = OnceLock::new();
    let hex = cached_path(&HEX, "M12 2L21 7V17L12 22L3 17V7Z");
    let hole = cached_path(&HOLE, "M12 8a4 4 0 1 1 0 8a4 4 0 1 1 0-8");
    let angle = if !running {
        0.0
    } else {
        let step_f = (time_sec / TOOL_SEC) % 6.0;
        let idx = step_f.floor();
        let frac = step_f - idx;
        let click = if frac < 0.46 {
            ease_in_out(frac / 0.46)
        } else {
            1.0
        };
        (idx + click) * (TAU / 6.0)
    };
    let s = push_path_transformed(Shape::new(), hex, w, color, |pt| rotate_about(pt, [12.0, 12.0], angle));
    push_path(s, hole, w, color)
}
