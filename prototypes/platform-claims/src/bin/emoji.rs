//! PROTOTYPE — claim: GPUI draws colour emoji (the Fingerprint) on macOS and Windows.
//! Run: cargo run --release --bin emoji   — then judge by eye (or screenshot).
use gpui::{App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};

/// The 64 SAS emoji (Matrix spec order); the Fingerprint shows 7 of them.
const SAS: [&str; 64] = [
    "🐶", "🐱", "🦁", "🐎", "🦄", "🐷", "🐘", "🐰", "🐼", "🐓", "🐧", "🐢", "🐟", "🐙", "🦋", "🌷",
    "🌳", "🌵", "🍄", "🌏", "🌙", "☁️", "🔥", "🍌", "🍎", "🍓", "🌽", "🍕", "🎂", "❤️", "😀", "🤖",
    "🎩", "👓", "🔧", "🎅", "👍", "☂️", "⌛", "⏰", "🎁", "💡", "📕", "✏️", "📎", "✂️", "🔒", "🔑",
    "🔨", "☎️", "🏁", "🚂", "🚲", "✈️", "🚀", "🏆", "⚽", "🎸", "🎺", "🔔", "⚓", "🎧", "📁", "📌",
];

struct Probe;

impl Render for Probe {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let fingerprint = [SAS[0], SAS[21], SAS[29], SAS[37], SAS[43], SAS[49], SAS[53]];
        let mut grid = div().flex().flex_wrap().gap_2();
        for (i, e) in SAS.iter().enumerate() {
            grid = grid.child(
                div().w(px(64.)).flex().flex_col().items_center()
                    .child(div().text_size(px(28.)).child(*e))
                    .child(div().text_xs().text_color(rgb(0x5c6370)).child(format!("{i}"))),
            );
        }
        div().size_full().bg(rgb(0x21252b)).text_color(rgb(0xabb2bf)).p_4().flex().flex_col().gap_4()
            .child("Fingerprint (7 SAS emoji, incl. VS16 sequences ☁️ ❤️ ☂️ ✏️ ☎️ ✈️):")
            .child(div().flex().gap_4().text_size(px(40.)).children(fingerprint.iter().map(|e| div().child(*e))))
            .child(div().text_sm().child("Inline in text: Ana 🐶☁️❤️☂️✏️☎️✈️ wants to join"))
            .child(grid)
    }
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        let bounds = Bounds { origin: gpui::point(px(100.), px(100.)), size: size(px(760.), px(720.)) };
        cx.open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            |_, cx| cx.new(|_| Probe),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
