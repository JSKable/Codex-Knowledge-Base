//! Lightweight SVG charts and flow diagrams.

use leptos::prelude::*;
use serde_json::Value;

const PALETTE: [&str; 8] = ["#8b5cf6", "#ec4899", "#14b8a6", "#f59e0b", "#3b82f6", "#22c55e", "#ef4444", "#a855f7"];

fn fmt_num(v: f64) -> String {
    if v.abs() >= 1_000_000.0 {
        format!("{:.1}M", v / 1_000_000.0)
    } else if v.abs() >= 10_000.0 {
        format!("{:.0}k", v / 1000.0)
    } else if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

#[component]
pub fn Chart(data: Value) -> impl IntoView {
    let labels: Vec<String> = data["labels"].as_array().map(|a| a.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
    let values: Vec<f64> = data["values"].as_array().map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect()).unwrap_or_default();
    let unit = data["unit"].as_str().unwrap_or("").to_string();
    let title = data["title"].as_str().unwrap_or("").to_string();
    let kind = data["type"].as_str().unwrap_or("bar").to_string();
    let body = if kind == "pie" { pie(&labels, &values, &unit).into_any() } else { bars(&labels, &values, &unit).into_any() };
    view! {
        <figure class="chart">
            {(!title.is_empty()).then(|| view! { <figcaption>{title}</figcaption> })}
            {body}
        </figure>
    }
}

fn bars(labels: &[String], values: &[f64], unit: &str) -> impl IntoView {
    let w = 640.0;
    let h = 260.0;
    let pad_l = 44.0;
    let pad_b = 36.0;
    let max = values.iter().cloned().fold(0.0f64, f64::max).max(1.0);
    let n = values.len().max(1) as f64;
    let slot = (w - pad_l - 10.0) / n;
    let bw = (slot * 0.62).min(64.0);
    let grid: Vec<_> = (0..=4)
        .map(|i| {
            let v = max * i as f64 / 4.0;
            let y = h - pad_b - (h - pad_b - 14.0) * i as f64 / 4.0;
            view! {
                <line x1=pad_l y1=y x2=w - 6.0 y2=y class="grid-line"/>
                <text x=pad_l - 8.0 y=y + 4.0 text-anchor="end" class="axis">{fmt_num(v)}</text>
            }
        })
        .collect();
    let bars: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let bh = (h - pad_b - 14.0) * v / max;
            let x = pad_l + slot * i as f64 + (slot - bw) / 2.0;
            let y = h - pad_b - bh;
            let label: String = labels.get(i).cloned().unwrap_or_default().chars().take(14).collect();
            view! {
                <g class="bar">
                    <rect x=x y=y width=bw height=bh.max(1.0) rx="6" fill=PALETTE[i % PALETTE.len()]><title>{format!("{}: {}{}", label, fmt_num(*v), unit)}</title></rect>
                    <text x=x + bw / 2.0 y=y - 6.0 text-anchor="middle" class="val">{format!("{}{}", fmt_num(*v), unit)}</text>
                    <text x=x + bw / 2.0 y=h - pad_b + 18.0 text-anchor="middle" class="axis">{label}</text>
                </g>
            }
        })
        .collect();
    view! { <svg viewBox=format!("0 0 {w} {h}") class="chart-svg">{grid}{bars}</svg> }
}

fn pie(labels: &[String], values: &[f64], unit: &str) -> impl IntoView {
    let total: f64 = values.iter().sum::<f64>().max(0.0001);
    let (cx, cy, r) = (130.0, 130.0, 110.0);
    let mut a0 = -std::f64::consts::FRAC_PI_2;
    let slices: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let a1 = a0 + v / total * std::f64::consts::TAU;
            let large = if a1 - a0 > std::f64::consts::PI { 1 } else { 0 };
            let d = format!(
                "M{cx},{cy} L{},{} A{r},{r} 0 {large} 1 {},{} Z",
                cx + r * a0.cos(),
                cy + r * a0.sin(),
                cx + r * a1.cos(),
                cy + r * a1.sin()
            );
            a0 = a1;
            view! { <path d=d fill=PALETTE[i % PALETTE.len()] stroke="var(--bg)" stroke-width="2"><title>{format!("{}: {}{}", labels.get(i).cloned().unwrap_or_default(), fmt_num(*v), unit)}</title></path> }
        })
        .collect();
    let legend: Vec<_> = labels
        .iter()
        .enumerate()
        .map(|(i, l)| {
            view! {
                <g transform=format!("translate(290,{})", 30 + i * 24)>
                    <rect width="12" height="12" rx="3" fill=PALETTE[i % PALETTE.len()]/>
                    <text x="20" y="11" class="axis big">{format!("{l} — {}{unit}", fmt_num(values.get(i).cloned().unwrap_or(0.0)))}</text>
                </g>
            }
        })
        .collect();
    view! { <svg viewBox="0 0 560 260" class="chart-svg">{slices}{legend}</svg> }
}

/// Daily bars for a (YYYY-MM-DD, value) series, with the total and peak above in
/// normal-size text. Series with fewer than three active days say so instead of
/// drawing a flat line that looks broken.
#[component]
pub fn AreaChart(series: Vec<(String, i64)>, #[prop(optional)] color: Option<&'static str>) -> impl IntoView {
    let color = color.unwrap_or("#8b5cf6");
    let total: i64 = series.iter().map(|s| s.1).sum();
    let active_days = series.iter().filter(|s| s.1 > 0).count();
    if active_days < 3 {
        return view! {
            <div class="chart-empty">
                <div class="chart-total">{total}</div>
                <div class="muted sm">{if total == 0 { "Nothing yet in the last 30 days.".to_string() } else { format!("Not enough data for a trend yet (activity on {active_days} day{}).", if active_days == 1 { "" } else { "s" }) }}</div>
            </div>
        }
        .into_any();
    }
    let max = series.iter().map(|s| s.1).max().unwrap_or(1).max(1);
    let (w, h) = (600.0, 120.0);
    let n = series.len() as f64;
    let slot = w / n;
    let bar = (slot * 0.7).max(2.0);
    let bars = series
        .iter()
        .enumerate()
        .map(|(i, (day, v))| {
            let bh = if *v == 0 { 1.5 } else { (h - 4.0) * *v as f64 / max as f64 };
            let x = i as f64 * slot + (slot - bar) / 2.0;
            view! {
                <rect x=x y=h - bh width=bar height=bh rx="2" fill=color opacity=if *v == 0 { "0.25" } else { "1" }>
                    <title>{format!("{}: {v}", short_date(day))}</title>
                </rect>
            }
        })
        .collect_view();
    let first = series.first().map(|s| short_date(&s.0)).unwrap_or_default();
    let last = series.last().map(|s| short_date(&s.0)).unwrap_or_default();
    view! {
        <div class="daily-chart">
            <div class="chart-head"><span class="chart-total">{total}</span><span class="muted xs">{format!("peak {max} on one day")}</span></div>
            <svg viewBox=format!("0 0 {w} {h}") preserveAspectRatio="none" class="chart-svg bars" role="img"
                aria-label=format!("{total} in total over {} days, at most {max} in one day", series.len())>{bars}</svg>
            <div class="chart-axis muted xs"><span>{first}</span><span>{last}</span></div>
        </div>
    }
    .into_any()
}

/// "2026-12-14" → "Dec 14".
fn short_date(d: &str) -> String {
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut it = d.split('-');
    match (it.next(), it.next().and_then(|m| m.parse::<usize>().ok()), it.next().and_then(|x| x.parse::<u32>().ok())) {
        (Some(_), Some(m), Some(day)) if (1..=12).contains(&m) => format!("{} {day}", M[m - 1]),
        _ => d.to_string(),
    }
}

/// Vertical process flow: terminals (pills), processes (rects), decisions (diamonds).
#[component]
pub fn Flow(data: Value) -> impl IntoView {
    let nodes = data["nodes"].as_array().cloned().unwrap_or_default();
    let edges = data["edges"].as_array().cloned().unwrap_or_default();
    let (w, nh, gap) = (420.0, 56.0, 44.0);
    let cx = w / 2.0;
    let y_of = |i: usize| 20.0 + i as f64 * (nh + gap);
    let h = y_of(nodes.len()) + 10.0;
    let shapes: Vec<_> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let label = n["label"].as_str().unwrap_or("").to_string();
            let kind = n["kind"].as_str().unwrap_or("process");
            let y = y_of(i);
            let shape = match kind {
                "decision" => view! { <path d=format!("M{cx},{y} L{},{} L{cx},{} L{},{} Z", cx + 120.0, y + nh / 2.0, y + nh, cx - 120.0, y + nh / 2.0) class="flow-node decision"/> }.into_any(),
                "terminal" => view! { <rect x=cx - 120.0 y=y width="240" height=nh rx=nh / 2.0 class="flow-node terminal"/> }.into_any(),
                _ => view! { <rect x=cx - 130.0 y=y width="260" height=nh rx="10" class="flow-node"/> }.into_any(),
            };
            view! {
                <g>{shape}<text x=cx y=y + nh / 2.0 + 5.0 text-anchor="middle" class="flow-text">{label.chars().take(38).collect::<String>()}</text></g>
            }
        })
        .collect();
    let arrows: Vec<_> = edges
        .iter()
        .filter_map(|e| {
            let a = e[0].as_u64()? as usize;
            let b = e[1].as_u64()? as usize;
            let label = e[2].as_str().unwrap_or("").to_string();
            let y1 = y_of(a) + nh;
            let y2 = y_of(b);
            Some(view! {
                <g>
                    <line x1=cx y1=y1 x2=cx y2=y2 - 4.0 class="flow-edge" marker-end="url(#arrowhead)"/>
                    {(!label.is_empty()).then(|| view! { <text x=cx + 8.0 y=(y1 + y2) / 2.0 + 4.0 class="axis">{label}</text> })}
                </g>
            })
        })
        .collect();
    view! {
        <figure class="chart flow">
            <svg viewBox=format!("0 0 {w} {h}") class="chart-svg" style=format!("max-width:{w}px")>
                <defs><marker id="arrowhead" markerWidth="10" markerHeight="8" refX="8" refY="4" orient="auto"><path d="M0,0 L10,4 L0,8 z" fill="var(--muted)"/></marker></defs>
                {arrows}{shapes}
            </svg>
        </figure>
    }
}
