//! Public SVG badges: `/badge/{slug}/status.svg` and `/badge/{slug}/uptime.svg?window=24h|7d|30d`.
//!
//! Only monitors that opted in (`"public": true`) can be shown. A private monitor and a missing one produce the
//! same response, and a badge only ever carries the monitor name, its status and a percentage.

use crate::{api::monitor_state, db, state::AppState};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const NAVY: &str = "#0B2150";
const MINT: &str = "#5FE3B0";
const AMBER: &str = "#F5A524";
const CORAL: &str = "#FF6B5E";
const GREY: &str = "#C3CCD8";
const CACHE_TTL: Duration = Duration::from_secs(30);

/// Approximate Verdana 11px advance widths. An `<img>` SVG cannot load web fonts, so `textLength` below forces the
/// text to the width computed here and the layout holds whichever fallback font renders it.
fn text_width(s: &str) -> u32 {
    let units: f32 = s
        .chars()
        .map(|c| match c {
            'i' | 'l' | 'j' | '.' | ',' | ':' | ';' | '|' | '!' | '\'' | ' ' => 3.4,
            'f' | 't' | 'r' | '(' | ')' | '-' => 4.6,
            'm' | 'w' => 9.6,
            'M' | 'W' => 10.6,
            'A'..='Z' => 7.6,
            _ => 6.4,
        })
        .sum();
    units.ceil() as u32
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max - 1).collect::<String>() + "…" }
}

/// Flat two-segment badge: navy label, coloured value.
pub fn render(label: &str, value: &str, colour: &str) -> String {
    let (label, value) = (truncate(label, 40), truncate(value, 24));
    let (lw, vw) = (text_width(&label), text_width(&value));
    let (lbox, vbox) = (lw + 14, vw + 14);
    let total = lbox + vbox;
    let (l, v) = (escape(&label), escape(&value));
    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{total}" height="20" role="img" aria-label="{l}: {v}">"##,
            r##"<title>{l}: {v}</title><clipPath id="r"><rect width="{total}" height="20" rx="4"/></clipPath>"##,
            r##"<g clip-path="url(#r)"><rect width="{lbox}" height="20" fill="{navy}"/><rect x="{lbox}" width="{vbox}" height="20" fill="{colour}"/></g>"##,
            r##"<g text-anchor="middle" font-family="Verdana,DejaVu Sans,sans-serif" font-size="11">"##,
            r##"<text x="{lx}" y="14" fill="#fff" textLength="{lw}" lengthAdjust="spacingAndGlyphs">{l}</text>"##,
            r##"<text x="{vx}" y="14" fill="{navy}" font-weight="bold" textLength="{vw}" lengthAdjust="spacingAndGlyphs">{v}</text></g></svg>"##,
        ),
        total = total,
        l = l,
        v = v,
        lbox = lbox,
        vbox = vbox,
        navy = NAVY,
        colour = colour,
        lx = lbox as f32 / 2.0,
        vx = lbox as f32 + vbox as f32 / 2.0,
        lw = lw,
        vw = vw,
    )
}

fn uptime_colour(pct: f64) -> &'static str {
    if pct >= 99.5 {
        MINT
    } else if pct >= 95.0 {
        AMBER
    } else {
        CORAL
    }
}

fn pct_text(v: f64) -> String {
    if v >= 99.995 { "100%".into() } else { format!("{v:.2}%") }
}

fn badge_response(status: StatusCode, svg: String, max_age: u32) -> Response {
    let mut resp = (status, svg).into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/svg+xml"));
    // Always an explicit short TTL: without one a CDN falls back to hours (it already cached our HTML once).
    h.insert(header::CACHE_CONTROL, HeaderValue::from_str(&format!("public, max-age={max_age}, s-maxage={max_age}")).unwrap());
    h.insert("cross-origin-resource-policy", HeaderValue::from_static("cross-origin"));
    resp
}

fn not_found() -> Response {
    badge_response(StatusCode::NOT_FOUND, render("uptimer", "not found", GREY), 30)
}

#[derive(Deserialize)]
pub struct BadgeQuery {
    window: Option<String>,
}

pub async fn badge(State(st): State<Arc<AppState>>, Path((slug, file)): Path<(String, String)>, Query(q): Query<BadgeQuery>) -> Response {
    let kind = match file.as_str() {
        "status.svg" => "status",
        "uptime.svg" => "uptime",
        _ => return not_found(),
    };
    let (window, secs) = match q.window.as_deref().unwrap_or("30d") {
        "24h" => ("24h", 86_400),
        "7d" => ("7d", 7 * 86_400),
        "30d" => ("30d", 30 * 86_400),
        _ => return badge_response(StatusCode::BAD_REQUEST, render("uptimer", "bad window", GREY), 30),
    };

    let key = format!("{slug}/{kind}/{window}");
    if let Some((at, svg)) = st.badge_cache.lock().unwrap().get(&key)
        && at.elapsed() < CACHE_TTL
    {
        return badge_response(StatusCode::OK, svg.clone(), 60);
    }

    let monitor = match db::get_public_by_slug(&st.pool, &slug).await {
        Ok(Some(m)) => m,
        Ok(None) => return not_found(),
        Err(e) => {
            tracing::error!("badge lookup failed: {e}");
            return badge_response(StatusCode::INTERNAL_SERVER_ERROR, render("uptimer", "error", GREY), 10);
        }
    };

    let svg = match build(&st, &monitor, kind, window, secs).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("badge query failed: {e}");
            return badge_response(StatusCode::INTERNAL_SERVER_ERROR, render("uptimer", "error", GREY), 10);
        }
    };
    st.badge_cache.lock().unwrap().insert(key, (Instant::now(), svg.clone()));
    badge_response(StatusCode::OK, svg, 60)
}

async fn build(st: &AppState, m: &db::Monitor, kind: &str, window: &str, secs: i64) -> sqlx::Result<String> {
    if kind == "uptime" {
        return Ok(match db::uptime(&st.pool, m.id, db::now() - secs).await? {
            Some(v) => render(&format!("uptime {window}"), &pct_text(v), uptime_colour(v)),
            None => render(&format!("uptime {window}"), "n/a", GREY),
        });
    }
    let open = db::open_incident(&st.pool, m.id).await?.is_some();
    let has_checks = !db::recent_checks(&st.pool, m.id, 1).await?.is_empty();
    let (text, colour) = match monitor_state(m.enabled, open, has_checks) {
        "up" => ("up", MINT),
        "down" => ("down", CORAL),
        "paused" => ("paused", GREY),
        _ => ("pending", GREY),
    };
    Ok(render(&m.name, text, colour))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_follow_thresholds() {
        assert_eq!(uptime_colour(100.0), MINT);
        assert_eq!(uptime_colour(99.5), MINT);
        assert_eq!(uptime_colour(99.49), AMBER);
        assert_eq!(uptime_colour(95.0), AMBER);
        assert_eq!(uptime_colour(94.99), CORAL);
        assert_eq!(pct_text(99.9999), "100%");
        assert_eq!(pct_text(99.98), "99.98%");
    }

    #[test]
    fn text_is_escaped_and_svg_is_well_formed() {
        let svg = render(r#"<script>"a" & 'b'"#, "x\ny", MINT);
        assert!(!svg.contains("<script>"), "{svg}");
        assert!(svg.contains("&lt;script&gt;") && svg.contains("&amp;") && svg.contains("&quot;"));
        assert!(!svg.contains('\n'));
        // Every opened tag is closed: a cheap well-formedness check without an XML dependency.
        assert_eq!(svg.matches("<text").count(), svg.matches("</text>").count());
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
    }

    #[test]
    fn long_text_is_truncated_and_widths_grow() {
        let long = render(&"x".repeat(200), "up", MINT);
        assert!(long.contains('…'));
        let short = render("a", "up", MINT);
        let w = |s: &str| -> u32 { s.split("width=\"").nth(1).unwrap().split('"').next().unwrap().parse().unwrap() };
        assert!(w(&long) > w(&short));
        assert!(w(&long) < 600, "label cap keeps badges bounded");
    }
}
