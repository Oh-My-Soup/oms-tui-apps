//! Structured retrospective metrics and card builder for `/wrapped`.

use serde::{Deserialize, Serialize};

use crate::sanitize::sanitize_single_line;

/// Maximum ranked items retained per leaderboard (`CS-37`).
pub const MAX_RANKED_ITEMS: usize = 12;

/// Maximum highlight strings retained in [`WrappedMetrics`] (`CS-37`).
pub const MAX_HIGHLIGHTS: usize = 12;

/// Maximum cards emitted in a single Wrapped deck (`CS-37`).
pub const MAX_WRAPPED_CARDS: usize = 32;

const MONTH_LABELS: [&str; 12] = ["J", "F", "M", "A", "M", "J", "J", "A", "S", "O", "N", "D"];

/// Color theme category for one Wrapped card.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WrappedCategory {
    /// Opening title card.
    #[default]
    Intro,
    /// Activity streaks, hours, and calendar rhythm.
    Time,
    /// Prompting style and highlights.
    Voice,
    /// Favorite AI models and token usage.
    Models,
    /// Agent tool calls and automation stats.
    Agent,
    /// Most active repositories and milestones.
    Projects,
    /// Closing summary card.
    Outro,
}

impl WrappedCategory {
    /// Canonical gradient identifier used in SVG defs (strictly static literal).
    pub const fn gradient_id(self) -> &'static str {
        match self {
            Self::Intro => "intro",
            Self::Time => "time",
            Self::Voice => "voice",
            Self::Models => "models",
            Self::Agent => "agent",
            Self::Projects => "projects",
            Self::Outro => "outro",
        }
    }

    /// Display title for the category.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Intro => "oms Wrapped",
            Self::Time => "Time & Devotion",
            Self::Voice => "Your Voice",
            Self::Models => "Model Explorer",
            Self::Agent => "The Agent at Work",
            Self::Projects => "Projects & Milestones",
            Self::Outro => "That's a wrap",
        }
    }
}

/// One ranked entity (model, tool, or project) in [`WrappedMetrics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedRankedItem {
    /// Display name of the model, tool, or project.
    pub name: String,
    /// Usage count (calls, sessions, or turns).
    pub count: u64,
    /// Optional detail label (e.g., `"42%"` or `"1.2M tok"`).
    pub detail: String,
}

/// Aggregate session telemetry injected into [`crate::wrapped::WrappedDeckApp`] (`CS-29`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WrappedMetrics {
    /// Retrospective period label (e.g. `"2026"`).
    pub year_label: String,
    /// User or workspace display label.
    pub display_name: String,
    /// Total completed sessions.
    pub session_count: u64,
    /// Total user/assistant turns.
    pub total_turns: u64,
    /// Total tokens processed (input + output).
    pub total_tokens: u64,
    /// Aggregate estimated cost in USD.
    pub total_cost_usd: f64,
    /// Distinct active calendar days.
    pub active_days: u32,
    /// Longest consecutive active day streak.
    pub longest_streak_days: u32,
    /// Most active local hour of day (`0..=23`).
    pub peak_hour: u8,
    /// Ranked models by usage.
    pub top_models: Vec<WrappedRankedItem>,
    /// Ranked tools by invocation count.
    pub top_tools: Vec<WrappedRankedItem>,
    /// Ranked projects by session count.
    pub top_projects: Vec<WrappedRankedItem>,
    /// Sessions per calendar month (Jan..Dec).
    pub monthly_sessions: [u32; 12],
    /// Notable highlight strings.
    pub highlights: Vec<String>,
}

/// Horizontal meter row rendered inside a [`WrappedVisual::Meters`] card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedMeterRow {
    /// Left-hand label.
    pub label: String,
    /// Fill percentage clamped to `0..=100`.
    pub percent: u8,
    /// Right-hand value text.
    pub text: String,
}

/// Visual graphic embedded in the lower half of a [`WrappedCard`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WrappedVisual {
    /// Text-only card with no embedded chart.
    #[default]
    None,
    /// Intro marquee scroller banner.
    Stars {
        /// Scrolling marquee line.
        scroller: String,
    },
    /// Progress ring (`0..=100`).
    Ring {
        /// Fill percentage clamped to `0..=100`.
        percent: u8,
        /// Large center label.
        label: String,
        /// Caption beneath the center label.
        caption: String,
    },
    /// Vertical bar chart with axis labels and optional peak callout.
    Bars {
        /// Bar heights (scaled against max value).
        values: Vec<u32>,
        /// Short axis labels aligned with `values`.
        labels: Vec<String>,
        /// Optional label above the highest bar.
        peak_label: Option<String>,
    },
    /// Horizontal comparison meters.
    Meters {
        /// Ordered meter rows.
        rows: Vec<WrappedMeterRow>,
    },
    /// Key-value recap table shown on the outro card.
    Summary {
        /// Label/value pairs.
        rows: Vec<(String, String)>,
    },
}

/// One slide in the `/wrapped` deck.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedCard {
    /// Stable card identifier (used for starring).
    pub id: String,
    /// Card theme category.
    pub category: WrappedCategory,
    /// Position indicator within the category (empty on intro/outro).
    pub ord: String,
    /// Uppercase kicker heading.
    pub kicker: String,
    /// Hero metric headline.
    pub hero: String,
    /// Hero unit or subtitle.
    pub unit: String,
    /// Narrative copy explaining the stat.
    pub copy: String,
    /// Embedded chart or graphic.
    pub visual: WrappedVisual,
    /// Optional small footnote at the bottom edge.
    pub foot: Option<String>,
}

/// Build a sanitized, bounded deck of [`WrappedCard`]s from [`WrappedMetrics`].
pub fn build_wrapped_cards(metrics: &WrappedMetrics) -> Vec<WrappedCard> {
    let year = fallback_non_empty(&metrics.year_label, "2026");
    let display = fallback_non_empty(&metrics.display_name, "OMS Developer");
    let mut cards = Vec::new();

    cards.push(WrappedCard {
        id: "intro".to_owned(),
        category: WrappedCategory::Intro,
        ord: String::new(),
        kicker: "OMS WRAPPED".to_owned(),
        hero: year.clone(),
        unit: display.clone(),
        copy: format!(
            "{} sessions across {} active days with {} total turns.",
            format_u64(metrics.session_count),
            metrics.active_days,
            format_u64(metrics.total_turns),
        ),
        visual: WrappedVisual::Stars {
            scroller: format!(
                "{display} * {} TOKENS * {} SESSIONS * {year}",
                format_compact_u64(metrics.total_tokens),
                format_u64(metrics.session_count)
            ),
        },
        foot: Some("Press Right/Space to advance, s to star, e to export SVG".to_owned()),
    });

    let peak_month_val = metrics.monthly_sessions.iter().copied().max().unwrap_or(0);
    cards.push(WrappedCard {
        id: "time-rhythm".to_owned(),
        category: WrappedCategory::Time,
        ord: "1/2".to_owned(),
        kicker: WrappedCategory::Time.title().to_owned(),
        hero: format!("{}d", metrics.active_days),
        unit: "active days".to_owned(),
        copy: format!(
            "Longest streak: {} days. Peak coding hour: {:02}:00.",
            metrics.longest_streak_days,
            metrics.peak_hour % 24,
        ),
        visual: WrappedVisual::Bars {
            values: metrics.monthly_sessions.to_vec(),
            labels: MONTH_LABELS.iter().map(|lbl| (*lbl).to_owned()).collect(),
            peak_label: (peak_month_val > 0).then(|| format!("{peak_month_val}")),
        },
        foot: None,
    });

    let active_pct =
        u8::try_from((u64::from(metrics.active_days).saturating_mul(100) / 365).min(100))
            .unwrap_or(100);
    cards.push(WrappedCard {
        id: "time-devotion".to_owned(),
        category: WrappedCategory::Time,
        ord: "2/2".to_owned(),
        kicker: "CONSISTENCY".to_owned(),
        hero: format!("{active_pct}%"),
        unit: "of the year in flow".to_owned(),
        copy: format!(
            "Averaged {} turns per session across {} sessions.",
            format_u64(
                metrics
                    .total_turns
                    .checked_div(metrics.session_count)
                    .unwrap_or(0)
            ),
            format_u64(metrics.session_count),
        ),
        visual: WrappedVisual::Ring {
            percent: active_pct,
            label: format!("{active_pct}%"),
            caption: format!("{} active days", metrics.active_days),
        },
        foot: None,
    });

    if !metrics.top_models.is_empty() {
        let top_models: Vec<&WrappedRankedItem> =
            metrics.top_models.iter().take(MAX_RANKED_ITEMS).collect();
        let leader = top_models
            .first()
            .map_or("Unknown", |item| item.name.as_str());
        let max_count = top_models
            .iter()
            .map(|item| item.count)
            .max()
            .unwrap_or(1)
            .max(1);
        let rows = top_models
            .iter()
            .take(5)
            .map(|item| WrappedMeterRow {
                label: sanitize_single_line(&item.name),
                percent: ratio_percent(item.count, max_count),
                text: fallback_non_empty(&item.detail, &format_u64(item.count)),
            })
            .collect();
        cards.push(WrappedCard {
            id: "models-top".to_owned(),
            category: WrappedCategory::Models,
            ord: "1/1".to_owned(),
            kicker: WrappedCategory::Models.title().to_owned(),
            hero: sanitize_single_line(leader),
            unit: "top model".to_owned(),
            copy: format!(
                "{} tokens processed at an estimated ${:.2} total spend.",
                format_compact_u64(metrics.total_tokens),
                sanitize_non_negative_f64(metrics.total_cost_usd),
            ),
            visual: WrappedVisual::Meters { rows },
            foot: None,
        });
    }

    if !metrics.top_tools.is_empty() {
        let top_tools: Vec<&WrappedRankedItem> =
            metrics.top_tools.iter().take(MAX_RANKED_ITEMS).collect();
        let total_tool_calls: u64 = top_tools
            .iter()
            .map(|item| item.count)
            .fold(0u64, u64::saturating_add);
        let max_count = top_tools
            .iter()
            .map(|item| item.count)
            .max()
            .unwrap_or(1)
            .max(1);
        let rows = top_tools
            .iter()
            .take(5)
            .map(|item| WrappedMeterRow {
                label: sanitize_single_line(&item.name),
                percent: ratio_percent(item.count, max_count),
                text: fallback_non_empty(&item.detail, &format_u64(item.count)),
            })
            .collect();
        cards.push(WrappedCard {
            id: "agent-tools".to_owned(),
            category: WrappedCategory::Agent,
            ord: "1/1".to_owned(),
            kicker: WrappedCategory::Agent.title().to_owned(),
            hero: format_compact_u64(total_tool_calls),
            unit: "tool invocations".to_owned(),
            copy: format!(
                "Most used tool: {}.",
                top_tools
                    .first()
                    .map_or("none".to_owned(), |item| sanitize_single_line(&item.name))
            ),
            visual: WrappedVisual::Meters { rows },
            foot: None,
        });
    }

    if !metrics.top_projects.is_empty() {
        let top_projects: Vec<&WrappedRankedItem> =
            metrics.top_projects.iter().take(MAX_RANKED_ITEMS).collect();
        let max_count = top_projects
            .iter()
            .map(|item| item.count)
            .max()
            .unwrap_or(1)
            .max(1);
        let rows = top_projects
            .iter()
            .take(5)
            .map(|item| WrappedMeterRow {
                label: sanitize_single_line(&item.name),
                percent: ratio_percent(item.count, max_count),
                text: fallback_non_empty(&item.detail, &format_u64(item.count)),
            })
            .collect();
        cards.push(WrappedCard {
            id: "projects-top".to_owned(),
            category: WrappedCategory::Projects,
            ord: "1/1".to_owned(),
            kicker: WrappedCategory::Projects.title().to_owned(),
            hero: top_projects.first().map_or("Workspace".to_owned(), |item| {
                sanitize_single_line(&item.name)
            }),
            unit: "most visited project".to_owned(),
            copy: format!(
                "{} projects touched across {year}.",
                metrics.top_projects.len()
            ),
            visual: WrappedVisual::Meters { rows },
            foot: None,
        });
    }

    let highlight_copy = metrics
        .highlights
        .iter()
        .take(MAX_HIGHLIGHTS)
        .map(|item| sanitize_single_line(item))
        .find(|item| !item.is_empty())
        .unwrap_or_else(|| format!("Thanks for building with OMS in {year}."));

    let summary_rows = vec![
        ("Sessions".to_owned(), format_u64(metrics.session_count)),
        ("Turns".to_owned(), format_u64(metrics.total_turns)),
        (
            "Tokens".to_owned(),
            format_compact_u64(metrics.total_tokens),
        ),
        (
            "Est. Spend".to_owned(),
            format!("${:.2}", sanitize_non_negative_f64(metrics.total_cost_usd)),
        ),
        (
            "Top Model".to_owned(),
            metrics
                .top_models
                .first()
                .map_or_else(|| "-".to_owned(), |item| sanitize_single_line(&item.name)),
        ),
        (
            "Top Project".to_owned(),
            metrics
                .top_projects
                .first()
                .map_or_else(|| "-".to_owned(), |item| sanitize_single_line(&item.name)),
        ),
    ];

    cards.push(WrappedCard {
        id: "outro".to_owned(),
        category: WrappedCategory::Outro,
        ord: String::new(),
        kicker: WrappedCategory::Outro.title().to_owned(),
        hero: year,
        unit: display,
        copy: highlight_copy,
        visual: WrappedVisual::Summary { rows: summary_rows },
        foot: Some("OMS Wrapped".to_owned()),
    });

    cards.truncate(MAX_WRAPPED_CARDS);
    cards
}

fn fallback_non_empty(raw: &str, fallback: &str) -> String {
    let clean = sanitize_single_line(raw).trim().to_owned();
    if clean.is_empty() {
        fallback.to_owned()
    } else {
        clean
    }
}

fn ratio_percent(value: u64, max_value: u64) -> u8 {
    if max_value == 0 {
        return 0;
    }
    let scaled = (u128::from(value).saturating_mul(100)) / u128::from(max_value);
    u8::try_from(scaled.min(100)).unwrap_or(100)
}

fn sanitize_non_negative_f64(value: f64) -> f64 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        0.0
    }
}

fn format_u64(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let len = digits.len();
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len.saturating_sub(idx)).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_compact_u64(value: u64) -> String {
    if value >= 1_000_000_000 {
        let whole = value / 1_000_000_000;
        let tenths = (value % 1_000_000_000) / 100_000_000;
        format!("{whole}.{tenths}B")
    } else if value >= 1_000_000 {
        let whole = value / 1_000_000;
        let tenths = (value % 1_000_000) / 100_000;
        format!("{whole}.{tenths}M")
    } else if value >= 1_000 {
        let whole = value / 1_000;
        let tenths = (value % 1_000) / 100;
        format!("{whole}.{tenths}K")
    } else {
        value.to_string()
    }
}
