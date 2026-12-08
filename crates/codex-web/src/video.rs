//! Video messages: record screen, camera, or screen with a camera bubble (composited on a
//! canvas), preview, and upload as media that can be embedded in docs and whiteboards.

use crate::{api, icons::Icon, state::*};
use codex_core::*;
use leptos::prelude::*;
use send_wrapper::SendWrapper;
use std::{cell::RefCell, rc::Rc};
use wasm_bindgen::{prelude::Closure, JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{MediaRecorder, MediaStream};

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Setup,
    Recording,
    Preview,
    Uploading,
}

struct Rec {
    recorder: Option<MediaRecorder>,
    streams: Vec<MediaStream>,
    chunks: Rc<RefCell<Vec<JsValue>>>,
    blob: Option<web_sys::Blob>,
    raf_alive: Rc<RefCell<bool>>,
}

impl Rec {
    fn stop_tracks(&mut self) {
        *self.raf_alive.borrow_mut() = false;
        for s in self.streams.drain(..) {
            for t in s.get_tracks().iter() {
                if let Ok(t) = t.dyn_into::<web_sys::MediaStreamTrack>() {
                    t.stop();
                }
            }
        }
    }
}

async fn user_media(video: bool, audio: bool) -> Result<MediaStream, String> {
    let md = window().navigator().media_devices().map_err(|_| "Media devices unavailable".to_string())?;
    let c = web_sys::MediaStreamConstraints::new();
    c.set_video(&JsValue::from_bool(video));
    c.set_audio(&JsValue::from_bool(audio));
    let p = md.get_user_media_with_constraints(&c).map_err(|_| "Camera/microphone not available".to_string())?;
    JsFuture::from(p).await.map_err(|_| "Permission denied for camera/microphone".to_string())?.dyn_into::<MediaStream>().map_err(|_| "bad stream".into())
}

async fn display_media() -> Result<MediaStream, String> {
    let md = window().navigator().media_devices().map_err(|_| "Media devices unavailable".to_string())?;
    let c = web_sys::DisplayMediaStreamConstraints::new();
    c.set_video(&JsValue::from_bool(true));
    let p = md.get_display_media_with_constraints(&c).map_err(|_| "Screen capture is not supported here".to_string())?;
    JsFuture::from(p).await.map_err(|_| "Screen sharing was cancelled".to_string())?.dyn_into::<MediaStream>().map_err(|_| "bad stream".into())
}

fn video_el(stream: &MediaStream) -> web_sys::HtmlVideoElement {
    let v: web_sys::HtmlVideoElement = document().create_element("video").unwrap().unchecked_into();
    v.set_muted(true);
    v.set_src_object(Some(stream));
    let _ = v.play();
    v
}

fn pick_mime() -> String {
    for m in ["video/webm;codecs=vp9,opus", "video/webm;codecs=vp8,opus", "video/webm", "video/mp4"] {
        if MediaRecorder::is_type_supported(m) {
            return m.to_string();
        }
    }
    String::new()
}

#[component]
pub fn Recorder(#[prop(into)] space: String, on_close: Callback<()>, on_done: Callback<Media>) -> impl IntoView {
    let mode = RwSignal::new("both".to_string());
    let phase = RwSignal::new(Phase::Setup);
    let elapsed = RwSignal::new(0u32);
    let title = RwSignal::new(String::new());
    let preview_url = RwSignal::new(String::new());
    let rec = StoredValue::new(SendWrapper::new(Rc::new(RefCell::new(Rec { recorder: None, streams: vec![], chunks: Rc::new(RefCell::new(vec![])), blob: None, raf_alive: Rc::new(RefCell::new(false)) }))));
    let live_ref = NodeRef::<leptos::html::Video>::new();
    let space = StoredValue::new(space);

    let cleanup = move || {
        rec.with_value(|r| {
            let mut r = r.borrow_mut();
            if let Some(m) = &r.recorder {
                if m.state() == web_sys::RecordingState::Recording {
                    let _ = m.stop();
                }
            }
            r.stop_tracks();
        });
    };
    on_cleanup(cleanup);

    let start = move |_| {
        let m = mode.get_untracked();
        spawn(async move {
            let mic = user_media(false, true).await.ok();
            let (out, mut streams): (MediaStream, Vec<MediaStream>) = match m.as_str() {
                "camera" => {
                    let cam = user_media(true, true).await?;
                    (cam.clone(), vec![cam])
                }
                "screen" => {
                    let scr = display_media().await?;
                    let out = MediaStream::new().map_err(|_| "stream")?;
                    for t in scr.get_video_tracks().iter() {
                        out.add_track(&t.unchecked_into());
                    }
                    if let Some(mic) = &mic {
                        for t in mic.get_audio_tracks().iter() {
                            out.add_track(&t.unchecked_into());
                        }
                    }
                    (out, vec![scr])
                }
                _ => {
                    // screen + camera bubble composited on a canvas
                    let scr = display_media().await?;
                    let cam = user_media(true, false).await.ok();
                    let sv = video_el(&scr);
                    let cv = cam.as_ref().map(video_el);
                    let canvas: web_sys::HtmlCanvasElement = document().create_element("canvas").unwrap().unchecked_into();
                    canvas.set_width(1600);
                    canvas.set_height(900);
                    let ctx2d: web_sys::CanvasRenderingContext2d = canvas.get_context("2d").ok().flatten().ok_or("no canvas")?.unchecked_into();
                    let alive = rec.with_value(|r| r.borrow().raf_alive.clone());
                    *alive.borrow_mut() = true;
                    let f: Rc<RefCell<Option<Closure<dyn FnMut()>>>> = Rc::new(RefCell::new(None));
                    let g = f.clone();
                    let alive2 = alive.clone();
                    *g.borrow_mut() = Some(Closure::new(move || {
                        if !*alive2.borrow() {
                            return;
                        }
                        let (w, h) = (1600.0, 900.0);
                        ctx2d.set_fill_style_str("#0b0b10");
                        ctx2d.fill_rect(0.0, 0.0, w, h);
                        let (vw, vh) = (sv.video_width() as f64, sv.video_height() as f64);
                        if vw > 0.0 {
                            let s = (w / vw).min(h / vh);
                            let (dw, dh) = (vw * s, vh * s);
                            let _ = ctx2d.draw_image_with_html_video_element_and_dw_and_dh(&sv, (w - dw) / 2.0, (h - dh) / 2.0, dw, dh);
                        }
                        if let Some(cv) = &cv {
                            let r = 120.0;
                            let (cx, cy) = (w - r - 36.0, h - r - 36.0);
                            ctx2d.save();
                            ctx2d.begin_path();
                            let _ = ctx2d.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
                            ctx2d.close_path();
                            ctx2d.clip();
                            let (cw, ch) = (cv.video_width() as f64, cv.video_height() as f64);
                            if cw > 0.0 {
                                let s = (2.0 * r / cw).max(2.0 * r / ch);
                                let _ = ctx2d.draw_image_with_html_video_element_and_dw_and_dh(cv, cx - cw * s / 2.0, cy - ch * s / 2.0, cw * s, ch * s);
                            }
                            ctx2d.restore();
                            ctx2d.set_stroke_style_str("#7c5cff");
                            ctx2d.set_line_width(6.0);
                            ctx2d.begin_path();
                            let _ = ctx2d.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
                            ctx2d.stroke();
                        }
                        let _ = window().request_animation_frame(f.borrow().as_ref().unwrap().as_ref().unchecked_ref());
                    }));
                    let _ = window().request_animation_frame(g.borrow().as_ref().unwrap().as_ref().unchecked_ref());
                    std::mem::forget(g);
                    let out = canvas.capture_stream().map_err(|_| "Canvas capture unsupported")?;
                    if let Some(mic) = &mic {
                        for t in mic.get_audio_tracks().iter() {
                            out.add_track(&t.unchecked_into());
                        }
                    }
                    let mut s = vec![scr];
                    if let Some(c) = cam {
                        s.push(c);
                    }
                    (out, s)
                }
            };
            if let Some(mic) = mic {
                streams.push(mic);
            }
            // live preview
            if let Some(v) = live_ref.get_untracked() {
                let v: web_sys::HtmlVideoElement = (*v).clone().unchecked_into();
                v.set_muted(true);
                v.set_src_object(Some(&out));
                let _ = v.play();
            }
            let mime = pick_mime();
            let opts = web_sys::MediaRecorderOptions::new();
            if !mime.is_empty() {
                opts.set_mime_type(&mime);
            }
            let recorder = MediaRecorder::new_with_media_stream_and_media_recorder_options(&out, &opts).map_err(|_| "Recording is not supported in this browser")?;
            let chunks = rec.with_value(|r| r.borrow().chunks.clone());
            chunks.borrow_mut().clear();
            let ch = chunks.clone();
            let ondata = Closure::<dyn FnMut(web_sys::BlobEvent)>::new(move |e: web_sys::BlobEvent| {
                if let Some(b) = e.data() {
                    if b.size() > 0.0 {
                        ch.borrow_mut().push(b.into());
                    }
                }
            });
            recorder.set_ondataavailable(Some(ondata.as_ref().unchecked_ref()));
            ondata.forget();
            let ch2 = chunks.clone();
            let mime2 = if mime.is_empty() { "video/webm".to_string() } else { mime.split(';').next().unwrap_or("video/webm").to_string() };
            let onstop = Closure::<dyn FnMut()>::new(move || {
                let arr = js_sys::Array::new();
                for c in ch2.borrow().iter() {
                    arr.push(c);
                }
                let bag = web_sys::BlobPropertyBag::new();
                bag.set_type(&mime2);
                if let Ok(blob) = web_sys::Blob::new_with_blob_sequence_and_options(&arr, &bag) {
                    if let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) {
                        preview_url.set(url);
                    }
                    rec.with_value(|r| r.borrow_mut().blob = Some(blob));
                }
                rec.with_value(|r| r.borrow_mut().stop_tracks());
                phase.set(Phase::Preview);
            });
            recorder.set_onstop(Some(onstop.as_ref().unchecked_ref()));
            onstop.forget();
            // stop when the user ends screen sharing from the browser UI
            for s in &streams {
                for t in s.get_video_tracks().iter() {
                    let t: web_sys::MediaStreamTrack = t.unchecked_into();
                    let r2 = recorder.clone();
                    let onended = Closure::<dyn FnMut()>::new(move || {
                        if r2.state() == web_sys::RecordingState::Recording {
                            let _ = r2.stop();
                        }
                    });
                    t.set_onended(Some(onended.as_ref().unchecked_ref()));
                    onended.forget();
                }
            }
            recorder.start_with_time_slice(1000).map_err(|_| "Could not start recording")?;
            rec.with_value(|r| {
                let mut r = r.borrow_mut();
                r.recorder = Some(recorder);
                r.streams = streams;
            });
            elapsed.set(0);
            phase.set(Phase::Recording);
            Ok(())
        });
    };

    // timer
    let tick = set_interval_with_handle(
        move || {
            if phase.get_untracked() == Phase::Recording {
                elapsed.update(|e| *e += 1);
            }
        },
        std::time::Duration::from_secs(1),
    )
    .ok();
    on_cleanup(move || {
        if let Some(t) = tick {
            t.clear();
        }
    });

    let stop = move |_| {
        rec.with_value(|r| {
            if let Some(m) = &r.borrow().recorder {
                let _ = m.stop();
            }
        });
    };
    let retake = move |_| {
        preview_url.set(String::new());
        rec.with_value(|r| r.borrow_mut().blob = None);
        phase.set(Phase::Setup);
    };
    let save = move |_| {
        let Some(blob) = rec.with_value(|r| r.borrow().blob.clone()) else { return };
        let blob = SendWrapper::new(blob);
        phase.set(Phase::Uploading);
        let t = title.get_untracked();
        let name = if t.trim().is_empty() { format!("Video message {}", fmt_date(now_ms())) } else { t };
        let sp = space.get_value();
        spawn(async move {
            let mime = blob.type_();
            let r = api::upload(&blob, &format!("{name}.webm"), if mime.is_empty() { "video/webm" } else { &mime }, Some(&sp)).await;
            match r {
                Ok(m) => {
                    on_done.run(m);
                    Ok(())
                }
                Err(e) => {
                    phase.set(Phase::Preview);
                    Err(e)
                }
            }
        });
    };
    let close = move |_| {
        cleanup();
        on_close.run(());
    };

    view! {
        <div class="modal-backdrop">
            <div class="modal recorder" on:click=|ev| ev.stop_propagation()>
                <div class="panel-head"><h3><Icon name="video"/>" Record a video message"</h3><div class="grow"></div><button class="icon-btn" on:click=close><Icon name="x"/></button></div>
                <div class="rec-stage">
                    <video node_ref=live_ref class="rec-video" class:hidden=move || phase.get() != Phase::Recording playsinline=true muted=true></video>
                    {move || (phase.get() == Phase::Preview || phase.get() == Phase::Uploading).then(|| view! { <video class="rec-video" src=preview_url.get() controls=true playsinline=true></video> })}
                    {move || (phase.get() == Phase::Setup).then(|| view! {
                        <div class="rec-modes">
                            {[("both", "monitor", "Screen + camera", "Your screen with a camera bubble"), ("screen", "monitor", "Screen only", "Share a tab, window or screen"), ("camera", "camera", "Camera only", "Talk to your team face-to-face")].into_iter().map(|(k, i, l, d)| view! {
                                <button class="rec-mode" class:active=move || mode.get() == k on:click=move |_| mode.set(k.into())>
                                    <Icon name=i size=22/><b>{l}</b><span class="muted xs">{d}</span>
                                </button>
                            }).collect_view()}
                        </div>
                    })}
                    {move || (phase.get() == Phase::Recording).then(|| view! { <div class="rec-badge"><span class="rec-dot"></span>{format!("{:02}:{:02}", elapsed.get() / 60, elapsed.get() % 60)}</div> })}
                </div>
                {move || match phase.get() {
                    Phase::Setup => view! {
                        <div class="row gap end">
                            <span class="muted xs grow">"Microphone audio is included when available."</span>
                            <button class="btn primary" on:click=start><span class="rec-dot"></span>"Start recording"</button>
                        </div>
                    }.into_any(),
                    Phase::Recording => view! { <div class="row gap end"><button class="btn danger" on:click=stop>"■ Stop"</button></div> }.into_any(),
                    Phase::Preview | Phase::Uploading => view! {
                        <div class="row gap">
                            <input class="input grow" placeholder="Title (optional)" prop:value=move || title.get() on:input=move |ev| title.set(event_target_value(&ev))/>
                            <button class="btn ghost" on:click=retake disabled=move || phase.get() == Phase::Uploading>"Retake"</button>
                            <button class="btn primary" on:click=save disabled=move || phase.get() == Phase::Uploading>{move || if phase.get() == Phase::Uploading { "Uploading…" } else { "Insert video" }}</button>
                        </div>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}
