use cmnd_core::{format_bytes, format_percent, format_rate, MetricKind, Snapshot};
use gpui::{
    div, img, prelude::*, px, rgb, ClickEvent, FontWeight, Hsla, IntoElement, ParentElement,
    RenderImage, Styled, Window,
};
use std::sync::Arc;

pub(crate) const CARD_BG: u32 = 0xf6f7f9;
const CARD_BORDER: u32 = 0xe4e7ec;
const CARD_BG_SELECTED: u32 = 0xeef3fb;
const CARD_VALUE_TEXT: u32 = 0x111318;
const CARD_SUB_TEXT: u32 = 0x6e7681;

pub fn metric_card(
    kind: MetricKind,
    selected: bool,
    snapshot: &Snapshot,
    chart: Option<&Arc<RenderImage>>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let (value, sub) = card_text(kind, snapshot);
    let accent = metric_color(kind);

    div()
        .id(format!("card-{}", kind.title().to_lowercase()))
        .h_full()
        .flex_1()
        .relative()
        .overflow_hidden()
        .rounded_lg()
        .cursor_pointer()
        .bg(if selected {
            rgb(CARD_BG_SELECTED)
        } else {
            rgb(CARD_BG)
        })
        .border_1()
        .border_color(if selected {
            accent
        } else {
            rgb(CARD_BORDER).into()
        })
        .on_click(on_click)
        .when_some(chart.cloned(), |card, chart| {
            card.child(img(chart).absolute().size_full())
        })
        .child(
            div()
                .relative()
                .h_full()
                .flex()
                .flex_col()
                .justify_between()
                .p(px(12.0))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(accent)
                        .child(kind.title()),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(CARD_VALUE_TEXT))
                                .child(value),
                        )
                        .child(div().text_xs().text_color(rgb(CARD_SUB_TEXT)).child(sub)),
                ),
        )
}

fn card_text(kind: MetricKind, snapshot: &Snapshot) -> (String, String) {
    match kind {
        MetricKind::Cpu => (
            format_percent(snapshot.cpu_percent),
            "System load".to_string(),
        ),
        MetricKind::Memory => {
            let percent = if snapshot.memory_total_bytes > 0.0 {
                snapshot.memory_used_bytes / snapshot.memory_total_bytes * 100.0
            } else {
                0.0
            };
            (
                format_bytes(snapshot.memory_used_bytes),
                format!(
                    "{} of {}",
                    format_percent(percent),
                    format_bytes(snapshot.memory_total_bytes)
                ),
            )
        }
        MetricKind::Network => (
            format_rate(snapshot.net_rx_rate),
            format!("U {}", format_rate(snapshot.net_tx_rate)),
        ),
        MetricKind::Disk => (
            format_rate(snapshot.disk_read_rate + snapshot.disk_write_rate),
            format!("Used {}", format_percent(snapshot.disk_used_percent)),
        ),
    }
}

pub fn metric_color(kind: MetricKind) -> Hsla {
    let rgb_value = match kind {
        MetricKind::Cpu => 0xd97706,
        MetricKind::Memory => 0x16a34a,
        MetricKind::Network => 0x2563eb,
        MetricKind::Disk => 0xca8a04,
    };
    rgb(rgb_value).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_text_formats_each_metric() {
        let mut snapshot = Snapshot::empty();
        snapshot.cpu_percent = 12.5;
        snapshot.memory_used_bytes = 2.0 * 1024.0;
        snapshot.memory_total_bytes = 8.0 * 1024.0;
        snapshot.net_rx_rate = 1024.0;
        snapshot.net_tx_rate = 512.0;
        snapshot.disk_read_rate = 10.0;
        snapshot.disk_write_rate = 30.0;
        snapshot.disk_used_percent = 60.0;

        let (value, _) = card_text(MetricKind::Cpu, &snapshot);
        assert_eq!(value, "12.5%");

        let (value, sub) = card_text(MetricKind::Memory, &snapshot);
        assert_eq!(value, "2.0 KB");
        assert_eq!(sub, "25.0% of 8.0 KB");

        let (value, sub) = card_text(MetricKind::Network, &snapshot);
        assert_eq!(value, "1.0 KB/s");
        assert_eq!(sub, "U 512 B/s");

        let (value, sub) = card_text(MetricKind::Disk, &snapshot);
        assert_eq!(value, "40 B/s");
        assert_eq!(sub, "Used 60.0%");
    }

    #[test]
    fn metric_colors_are_distinct() {
        let colors = vec![
            metric_color(MetricKind::Cpu),
            metric_color(MetricKind::Memory),
            metric_color(MetricKind::Network),
            metric_color(MetricKind::Disk),
        ];
        for i in 0..colors.len() {
            for j in i + 1..colors.len() {
                assert_ne!(colors[i], colors[j]);
            }
        }
    }
}
