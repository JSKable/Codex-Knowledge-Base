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

/// Small area chart for (date, value) series.
#[component]
pub fn AreaChart(series: Vec<(String, i64)>, #[prop(optional)] color: Option<&'static str>) -> impl IntoView {
    let color = color.unwrap_or("#8b5cf6");
    let (w, h) = (600.0, 160.0);
    if series.is_empty() {
        return view! { <div class="empty sm">"No data yet"</div> }.into_any();
    }
    let max = series.iter().map(|s| s.1).max().unwrap_or(1).max(1) as f64;
    let n = (series.len().max(2) - 1) as f64;
    let pts: Vec<(f64, f64)> = series.iter().enumerate().map(|(i, s)| (8.0 + (w - 16.0) * i as f64 / n, h - 22.0 - (h - 40.0) * s.1 as f64 / max)).collect();
    let line = pts.iter().enumerate().map(|(i, (x, y))| format!("{}{x:.1},{y:.1}", if i == 0 { "M" } else { "L" })).collect::<String>();
    let area = format!("{line} L{:.1},{} L{:.1},{} Z", pts.last().unwrap().0, h - 22.0, pts[0].0, h - 22.0);
    let gid = format!("g{}", (js_sys::Math::random() * 1e6) as u32);
    let first = series.first().map(|s| s.0.clone()).unwrap_or_default();
    let last = series.last().map(|s| s.0.clone()).unwrap_or_default();
    view! {
        <svg viewBox=format!("0 0 {w} {h}") class="chart-svg area">
            <defs><linearGradient id=gid.clone() x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color=color stop-opacity="0.45"/><stop offset="1" stop-color=color stop-opacity="0"/></linearGradient></defs>
            <path d=area fill=format!("url(#{gid})")/>
            <path d=line fill="none" stroke=color stroke-width="2.5" stroke-linejoin="round"/>
            {pts.iter().zip(series.iter()).map(|((x, y), s)| view! { <circle cx=*x cy=*y r="3" fill=color><title>{format!("{}: {}", s.0, s.1)}</title></circle> }).collect_view()}
            <text x="8" y=h - 4.0 class="axis">{first}</text>
            <text x=w - 8.0 y=h - 4.0 text-anchor="end" class="axis">{last}</text>
            <text x=w - 8.0 y="14" text-anchor="end" class="axis">{format!("peak {}", max as i64)}</text>
        </svg>
    }
    .into_any()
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
