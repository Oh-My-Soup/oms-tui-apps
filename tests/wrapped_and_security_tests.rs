//! Integration tests for `/wrapped` deck, XSS-safe SVG generation, atomic export,
//! `oms-module.toml` validation, and `R16` approval isolation.

#![cfg(feature = "wrapped")]

use std::{fs, sync::Arc};

use oms_contracts::{ContractSlot, ModuleManifest};
use oms_sdk::FixedClock;
use oms_tui_apps::{
    AUXILIARY_APP_CAN_APPROVE, AppKeyCode, AppKeyEvent, AppOutcome, AuxiliarySurfaceGuard,
    WrappedCard, WrappedCategory, WrappedDeckApp, WrappedMetrics, WrappedRankedItem, WrappedVisual,
    render_to_test_string, render_wrapped_card_svg, render_wrapped_metrics_summary_svg,
    write_wrapped_card_svg,
};
use tempfile::tempdir;

fn sample_metrics() -> WrappedMetrics {
    WrappedMetrics {
        year_label: "2026".to_owned(),
        display_name: "Alice <script>alert(1)</script> & Co".to_owned(),
        session_count: 142,
        total_turns: 3_420,
        total_tokens: 18_500_000,
        total_cost_usd: 84.75,
        active_days: 210,
        longest_streak_days: 29,
        peak_hour: 15,
        top_models: vec![
            WrappedRankedItem {
                name: "claude-sonnet-4".to_owned(),
                count: 95,
                detail: "67%".to_owned(),
            },
            WrappedRankedItem {
                name: "gpt-5".to_owned(),
                count: 47,
                detail: "33%".to_owned(),
            },
        ],
        top_tools: vec![WrappedRankedItem {
            name: "read_file".to_owned(),
            count: 4_120,
            detail: "4.1K".to_owned(),
        }],
        top_projects: vec![WrappedRankedItem {
            name: "oms-next".to_owned(),
            count: 88,
            detail: "88 sessions".to_owned(),
        }],
        monthly_sessions: [8, 11, 14, 12, 16, 15, 10, 9, 13, 12, 11, 11],
        highlights: vec!["Shipped \"zero-trust\" sandbox & <safe> SVG".to_owned()],
    }
}

#[test]
fn wrapped_deck_navigates_stars_renders_and_exports_svg() {
    let clock = Arc::new(FixedClock::new(1_700_000_000_000));
    let metrics = sample_metrics();
    let mut app = WrappedDeckApp::from_metrics_with_clock(&metrics, clock);
    assert!(app.cards().len() >= 5);
    assert_eq!(app.current_index(), 0);

    // Render every card in the deck via headless TestBackend.
    for expected_idx in 0..app.cards().len() {
        assert_eq!(app.current_index(), expected_idx);
        let frame_out = render_to_test_string(100, 26, |frame| {
            let area = frame.area();
            app.render(frame, area);
        })
        .unwrap();
        assert_ne!(frame_out, "");
        assert!(!frame_out.contains('\x1b'));
        if expected_idx + 1 < app.cards().len() {
            assert_eq!(
                app.handle_key(AppKeyEvent::plain(AppKeyCode::Right)),
                AppOutcome::Continue
            );
        }
    }

    // Star the outro card and verify SVG clipboard export succeeds.
    assert_eq!(app.handle_key(AppKeyEvent::char('s')), AppOutcome::Continue);
    assert!(app.is_current_starred());

    let export = app.handle_key(AppKeyEvent::char('e'));
    let AppOutcome::CopyToClipboard(svg) = export else {
        panic!("expected CopyToClipboard outcome with SVG payload");
    };
    assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(svg.ends_with("</svg>"));
    assert!(!svg.contains("<script>"));
    assert!(svg.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
}

#[test]
fn wrapped_svg_escapes_xss_payloads_across_all_fields() {
    let adversarial_card = WrappedCard {
        id: "xss-probe".to_owned(),
        category: WrappedCategory::Outro,
        ord: "1/1".to_owned(),
        kicker: "</text><script>alert('kicker')</script>".to_owned(),
        hero: "\" onload=\"alert(1)".to_owned(),
        unit: "<img src=x onerror=alert(2)>".to_owned(),
        copy: "Click <a href=\"javascript:alert(3)\">here</a> & 'enjoy'\x1b[31m".to_owned(),
        visual: WrappedVisual::Summary {
            rows: vec![(
                "<svg/onload=alert(4)>".to_owned(),
                "\"'><script>pwn()</script>".to_owned(),
            )],
        },
        foot: Some("]]><script>alert(5)</script>".to_owned()),
    };

    let svg = render_wrapped_card_svg(&adversarial_card, 0, 3, "<script>alert('footer')</script>")
        .unwrap();

    assert!(!svg.contains("<script>"));
    assert!(!svg.contains("<img"));
    assert!(!svg.contains("<a href"));
    assert!(!svg.contains("<svg/onload"));
    assert!(!svg.contains('\x1b'));
    assert!(svg.contains("&lt;script&gt;"));
    assert!(svg.contains("&quot;"));
    assert!(svg.contains("&apos;"));
    assert!(svg.contains("&amp;"));
}

#[test]
fn wrapped_svg_atomic_export_writes_file_and_summary_helper_works() {
    let metrics = sample_metrics();
    let summary_svg = render_wrapped_metrics_summary_svg(&metrics).unwrap();
    assert!(summary_svg.contains("OMS Wrapped"));
    assert!(!summary_svg.contains("<script>"));

    let dir = tempdir().unwrap();
    let target = dir.path().join("wrapped-card.svg");
    let cards = oms_tui_apps::build_wrapped_cards(&metrics);
    write_wrapped_card_svg(&target, &cards[0], 0, cards.len(), "OMS Wrapped 2026").unwrap();

    let on_disk = fs::read_to_string(&target).unwrap();
    assert!(on_disk.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(on_disk.ends_with("</svg>"));
    assert!(!on_disk.contains("<script>"));
}

#[test]
fn module_manifest_and_approval_isolation_invariants_hold() {
    let manifest = ModuleManifest::from_toml_str(include_str!("../oms-module.toml"))
        .expect("oms-module.toml must parse cleanly");
    assert_eq!(manifest.module_id.as_str(), "oms/tui-apps");
    assert_eq!(manifest.module_package_version.to_string(), "0.1.0");
    assert_eq!(manifest.interfaces.len(), 1);
    assert_eq!(manifest.interfaces[0].slot, ContractSlot::Frontend);

    // RFC-0001 R16: auxiliary fullscreen apps never carry approval authority.
    const { assert!(!AUXILIARY_APP_CAN_APPROVE) };
    assert!(!AuxiliarySurfaceGuard::new().can_approve());
}

#[test]
fn crossterm_key_conversion_ignores_release_events_and_maps_ctrl_modifiers() {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    let release = KeyEvent::new_with_kind(
        KeyCode::Char('q'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    );
    assert!(AppKeyEvent::from_crossterm(release).is_none());

    let ctrl_c = KeyEvent::new_with_kind(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
        KeyEventKind::Press,
    );
    assert_eq!(
        AppKeyEvent::from_crossterm(ctrl_c),
        Some(AppKeyEvent::ctrl('c'))
    );
}

#[cfg(unix)]
#[test]
fn wrapped_svg_export_refuses_symlink_targets() {
    use std::os::unix::fs::symlink;

    let dir = tempdir().unwrap();
    let real_file = dir.path().join("real.svg");
    fs::write(&real_file, "original").unwrap();
    let link_path = dir.path().join("link.svg");
    symlink(&real_file, &link_path).unwrap();

    let metrics = sample_metrics();
    let cards = oms_tui_apps::build_wrapped_cards(&metrics);
    let err = write_wrapped_card_svg(&link_path, &cards[0], 0, cards.len(), "footer").unwrap_err();
    assert!(matches!(err, oms_tui_apps::TuiAppError::Io(_)));
    assert_eq!(fs::read_to_string(&real_file).unwrap(), "original");
}
