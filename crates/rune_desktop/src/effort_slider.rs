use rune::tok::motion;
use rune::{Color, El, Shape, TextStyle, col, el, row, text};

pub const EFFORT_TIERS: [&str; 5] = ["off", "low", "medium", "high", "xhigh"];
const TRACK_WIDTH: f32 = 222.0;
const TRACK_HEIGHT: f32 = 21.0;
const INSET: f32 = 12.0;
const KNOB_SIZE: f32 = 23.0;

const FAR_CLOUD_D: &str = "M 0 21 V 16 C 10 16 15 10.5 26 10.5 C 34 10.5 39 5.5 51 6 C 62 6.5 67 11.5 78 12.5 C 88 13.5 94 15 106 15 C 118 15 124 9.5 136 9.5 C 146 9.5 152 5 165 6 C 177 7 182 12 194 13.5 C 204 14.8 212 16 220 16 C 230 16 235 10.5 246 10.5 C 254 10.5 259 5.5 271 6 C 282 6.5 287 11.5 298 12.5 V 21 Z";
const NEAR_CLOUD_D: &str = "M 0 21 V 17 C 12 17 18 12 30 12.5 C 40 13 46 8 60 8.5 C 72 9 78 14 92 15 C 104 16 112 11.5 126 11.5 C 138 11.5 144 7.5 158 8 C 170 8.5 176 13.5 190 14.5 C 202 15.5 210 17 220 17 C 232 17 238 12 250 12.5 C 260 13 266 8 280 8.5 V 21 Z";
const FAR_MOUNTAIN_D: &str = "M 0 21 V 14 L 24 10 L 50 13 L 78 8 L 108 13 L 136 9.5 L 166 13.5 L 194 9 L 220 14 L 244 10 L 270 13 L 298 8 V 21 Z";
const NEAR_MOUNTAIN_D: &str = "M 0 21 V 16.5 L 18 11.5 L 38 15.5 L 62 8.5 L 88 15.5 L 114 10.5 L 142 16 L 170 7.8 L 196 14.5 L 220 16.5 L 238 11.5 L 258 15.5 L 282 8.5 V 21 Z";

fn hex(s: &str) -> Color {
    rune::color::hex(s).unwrap_or(Color::BLACK)
}

pub fn effort_slider<S: 'static>(
    selected: usize,
    dark: bool,
    on_select: fn(&mut S, usize),
) -> El {
    let clamped = selected.min(EFFORT_TIERS.len() - 1);
    let ratio = clamped as f32 / (EFFORT_TIERS.len() - 1) as f32;
    let knob_center_x = INSET + (TRACK_WIDTH - 2.0 * INSET) * ratio;
    let paint_w = knob_center_x.clamp(0.0, TRACK_WIDTH);

    let bed = if dark {
        hex("#27272d")
    } else {
        Color::BLACK.alpha(0.08)
    };
    let ink_faint = if dark { hex("#7c7c87") } else { hex("#6e7078") };
    let accent = if dark { hex("#38a1ff") } else { hex("#006fe0") };

    let header = row()
        .w_full()
        .h(16.0)
        .px(2.0)
        .center_y()
        .child(text("推理强度").font(TextStyle::new(11.5, 400.0)).color(ink_faint))
        .child(el().grow(1.0))
        .child(
            text(EFFORT_TIERS[clamped])
                .font(TextStyle::new(12.0, 500.0))
                .color(accent),
        );

    let sky_strip = if dark {
        el()
            .absolute(-10.0 * ratio, 0.0)
            .size(TRACK_WIDTH + 80.0, TRACK_HEIGHT)
            .linear_gradient(
                std::f32::consts::PI,
                [(0.0, hex("#1a2450")), (1.0, hex("#433f82"))],
            )
            .shape(
                Shape::new()
                    .fill_svg(FAR_MOUNTAIN_D, hex("#1f2c5b").alpha(0.55))
                    .fill_svg(NEAR_MOUNTAIN_D, hex("#0e1836").alpha(0.84)),
            )
    } else {
        el()
            .absolute(-10.0 * ratio, 0.0)
            .size(TRACK_WIDTH + 80.0, TRACK_HEIGHT)
            .linear_gradient(
                105.0_f32.to_radians(),
                [
                    (0.0, hex("#689ef0")),
                    (0.52, hex("#99c9fa")),
                    (1.0, hex("#ffe0a8")),
                ],
            )
            .shape(
                Shape::new()
                    .fill_svg(FAR_CLOUD_D, hex("#fffaf2").alpha(0.72 - 0.18 * ratio))
                    .fill_svg(NEAR_CLOUD_D, hex("#fffdf8").alpha(0.88 - 0.14 * ratio)),
            )
    };

    let filled_paint = el()
        .key("effort-paint")
        .absolute(0.0, 0.0)
        .size(paint_w, TRACK_HEIGHT)
        .clip_rounded(TRACK_HEIGHT * 0.5)
        .motion(motion::SNAPPY)
        .child(sky_strip);

    let mut lane = el()
        .key("effort-lane")
        .absolute(0.0, 4.5)
        .size(TRACK_WIDTH, TRACK_HEIGHT)
        .radius(TRACK_HEIGHT * 0.5)
        .clip_rounded(TRACK_HEIGHT * 0.5)
        .fill(bed)
        .child(filled_paint);

    for idx in 0..EFFORT_TIERS.len() {
        let tx = INSET + (TRACK_WIDTH - 2.0 * INSET) * (idx as f32 / (EFFORT_TIERS.len() - 1) as f32);
        let past = idx <= clamped;
        let dot = el()
            .absolute(tx - 1.5, TRACK_HEIGHT * 0.5 - 1.5)
            .size(3.0, 3.0)
            .radius(1.5)
            .fill(if past {
                Color::WHITE.alpha(0.84)
            } else {
                Color::BLACK.alpha(0.25)
            });
        lane = lane.child(dot);
    }

    // Golden sun / glowing moon orb knob with animated spring position.
    let knob_core = if dark {
        el()
            .size(19.0, 19.0)
            .radius(9.5)
            .linear_gradient(
                135.0_f32.to_radians(),
                [(0.0, hex("#fffef8")), (0.65, hex("#f6df98")), (1.0, hex("#2b3360"))],
            )
    } else {
        el()
            .size(19.0, 19.0)
            .radius(9.5)
            .linear_gradient(
                135.0_f32.to_radians(),
                [(0.0, hex("#fff4cc")), (0.5, hex("#ffe694")), (1.0, hex("#ffd670"))],
            )
    };

    let knob = el()
        .key("effort-knob")
        .absolute(knob_center_x - KNOB_SIZE * 0.5, 3.5)
        .size(KNOB_SIZE, KNOB_SIZE)
        .radius(KNOB_SIZE * 0.5)
        .fill(if dark { hex("#1d2246") } else { Color::WHITE })
        .border(0.75, if dark { Color::WHITE.alpha(0.22) } else { hex("#1c3056").alpha(0.1) })
        .shadow(6.0, 2.0, if dark { hex("#fff0ba").alpha(0.35) } else { hex("#ffd670").alpha(0.55) })
        .center()
        .motion(motion::SNAPPY)
        .child(knob_core);

    let seg_w = TRACK_WIDTH / EFFORT_TIERS.len() as f32;
    let mut track = el()
        .key("effort-track")
        .size(TRACK_WIDTH, 30.0)
        .child(lane)
        .child(knob);

    for idx in 0..EFFORT_TIERS.len() {
        let hit = el()
            .key(format!("effort-tier-{idx}"))
            .absolute(idx as f32 * seg_w, 0.0)
            .size(seg_w, 30.0)
            .focusable(true)
            .role("radio")
            .label(EFFORT_TIERS[idx])
            .checked(idx == clamped)
            .on_press(move |s: &mut S| on_select(s, idx));
        track = track.child(hit);
    }

    col().w_full().gap(4.0).child(header).child(track)
}
