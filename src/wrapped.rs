//! Interactive `/wrapped` retrospective deck and XSS-safe SVG card renderer (`wrapped`).
//!
//! Includes [`WrappedMetrics`], [`WrappedDeckApp`], [`render_wrapped_card_svg`], and
//! atomic SVG file export via `oms-platform-user` (`CS-49`).

mod deck;
mod metrics;
mod svg;

pub use self::{
    deck::WrappedDeckApp,
    metrics::{
        MAX_HIGHLIGHTS, MAX_RANKED_ITEMS, MAX_WRAPPED_CARDS, WrappedCard, WrappedCategory,
        WrappedMeterRow, WrappedMetrics, WrappedRankedItem, WrappedVisual, build_wrapped_cards,
    },
    svg::{
        MAX_SVG_BYTES, WRAPPED_SVG_HEIGHT, WRAPPED_SVG_WIDTH, render_wrapped_card_svg,
        render_wrapped_metrics_summary_svg, write_wrapped_card_svg,
    },
};
