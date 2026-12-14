//! Analytics: per-page engagement and cross-space organization metrics.

use crate::{api, charts::AreaChart, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;

#[component]
pub fn PageStatsPanel(page_id: String, on_close: Callback<()>) -> impl IntoView {
    let stats = RwSignal::new(None::<PageStats>);
    leptos::task::spawn_local(async move {
        match api::get::<PageStats>(&format!("/api/pages/{page_id}/stats")).await {
            Ok(s) => stats.set(Some(s)),
            Err(e) => ctx().err(e),
        }
    });
    view! {
        <div class="panel-head"><h3>"Page analytics"</h3><div class="grow"></div><button class="icon-btn" on:click=move |_| on_close.run(())><Icon name="x"/></button></div>
        {move || match stats.get() {
            None => view! { <div class="skeleton"></div> }.into_any(),
            Some(s) => view! {
                <div class="kpis small">
                    <Kpi label="Views" value=s.views/>
                    <Kpi label="Unique viewers" value=s.unique_viewers/>
                    <Kpi label="Comments" value=s.comments/>
                    <Kpi label="Reactions" value=s.reactions/>
                    <Kpi label="Versions" value=s.versions/>
                </div>
                <div class="label-sm">"Views, last 30 days"</div>
                <AreaChart series=s.daily.clone()/>
                <div class="label-sm">"Top viewers"</div>
                <div class="viewer-list">
                    {s.viewers.into_iter().map(|(n, v)| view! { <div class="row gap"><span class="grow">{n}</span><span class="muted xs">{format!("{v} views")}</span></div> }).collect_view()}
                </div>
            }.into_any(),
        }}
    }
}

#[component]
fn Kpi(label: &'static str, value: i64, #[prop(optional)] sub: Option<String>) -> impl IntoView {
    view! {
        <div class="kpi">
            <div class="kpi-value">{value}</div>
            <div class="kpi-label">{label}</div>
            {sub.map(|s| view! { <div class="muted xs">{s}</div> })}
        </div>
    }
}

#[component]
pub fn OrgAnalytics() -> impl IntoView {
    let c = ctx();
    let stats = RwSignal::new(None::<OrgStats>);
    let err = RwSignal::new(None::<String>);
    leptos::task::spawn_local(async move {
        match api::get::<OrgStats>("/api/analytics").await {
            Ok(s) => stats.set(Some(s)),
            Err(e) => err.set(Some(e)),
        }
    });
    view! {
        <div class="page-wrap wide">
            <h1>"Analytics"</h1>
            <p class="muted">{move || format!("Engagement across {} — last 30 days", c.info.get().name)}</p>
            {move || if let Some(e) = err.get() {
                return view! { <div class="empty">{e}</div> }.into_any();
            } else {
                match stats.get() {
                    None => view! { <div class="skeleton"></div><div class="skeleton"></div> }.into_any(),
                    Some(s) => {
                        let active_pct = if s.users > 0 { s.active_7d * 100 / s.users } else { 0 };
                        view! {
                            <div class="kpis">
                                <Kpi label="People" value=s.users/>
                                <Kpi label="Active (7 days)" value=s.active_7d sub=format!("{active_pct}% of people")/>
                                <Kpi label="Pages" value=s.pages/>
                                <Kpi label="Views (30 days)" value=s.views_30d/>
                            </div>
                            <div class="grid-3">
                                <div class="card"><div class="label-sm">"Page views"</div><AreaChart series=s.daily_views.clone()/></div>
                                <div class="card"><div class="label-sm">"Active people"</div><AreaChart series=s.daily_active.clone() color="#14b8a6"/></div>
                                <div class="card"><div class="label-sm">"Edits"</div><AreaChart series=s.daily_edits.clone() color="#f59e0b"/></div>
                            </div>
                            <div class="grid-2">
                                <div class="card">
                                    <div class="label-sm">"Spaces"</div>
                                    <table class="data-table">
                                        <thead><tr><th>"Space"</th><th class="num">"Pages"</th><th class="num">"New"</th><th class="num">"Views"</th><th class="num">"Readers"</th><th class="num">"Comments"</th><th class="num" title="Archived in the last 30 days">"Archived"</th></tr></thead>
                                        <tbody>
                                            {s.spaces.into_iter().map(|sp| view! {
                                                <tr>
                                                    <td><a href=format!("#/space/{}", sp.space_id)>{sp.icon.clone()}" "{sp.name.clone()}</a></td>
                                                    <td class="num">{sp.pages}</td>
                                                    <td class="num">{sp.created_30d}</td>
                                                    <td class="num">{sp.views_30d}</td>
                                                    <td class="num">{sp.unique_30d}</td>
                                                    <td class="num">{sp.comments_30d}</td>
                                                    <td class="num" title=format!("{} archived in the last 30 days, {} in total", sp.archived_30d, sp.archived_total)>{sp.archived_30d}</td>
                                                </tr>
                                            }).collect_view()}
                                        </tbody>
                                    </table>
                                </div>
                                <div class="card">
                                    <div class="label-sm">"Most viewed pages"</div>
                                    {
                                        let max = s.top_pages.iter().map(|p| p.2).max().unwrap_or(1).max(1);
                                        s.top_pages.into_iter().map(|(id, title, v)| view! {
                                            <a class="bar-row" href=format!("#/page/{id}")>
                                                <span class="truncate grow">{title}</span>
                                                <span class="bar-track"><span class="bar-fill" style=format!("width:{}%", v * 100 / max)></span></span>
                                                <span class="muted xs num">{v}</span>
                                            </a>
                                        }).collect_view()
                                    }
                                </div>
                            </div>
                        }.into_any()
                    }
                }
            }}
        </div>
    }
}
