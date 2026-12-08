//! After Dark – the whole app (state, ZIP reading, storage, resume tracking, UI) in Rust.
//! The HTML shell only provides static markup + CSS; every behaviour lives here.

use crate::parser::*;
use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    Blob, BlobPropertyBag, Element, Event, HtmlAnchorElement, HtmlElement, HtmlInputElement, HtmlSelectElement,
    IdbDatabase, IdbRequest, IdbTransactionMode, IntersectionObserver, IntersectionObserverEntry,
    IntersectionObserverInit, Url, Window,
};

const STORE: &str = "wcr.progress.v1";

// ───────────────────────── data ─────────────────────────

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
struct Anchor {
    i: usize,
    sig: String,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
struct Rec {
    #[serde(default)]
    opens: u32,
    #[serde(default)]
    first: Option<f64>,
    #[serde(default)]
    last: Option<f64>,
    #[serde(default, rename = "prevOpen")]
    prev_open: Option<f64>,
    #[serde(default)]
    total: usize,
    #[serde(default)]
    name: String,
    #[serde(default)]
    pos: Option<Anchor>,
    #[serde(default)]
    max: Option<Anchor>,
    #[serde(default)]
    me: Option<String>,
}

#[derive(Default)]
struct App {
    msgs: Vec<Msg>,
    sigs: Vec<String>,
    senders: Vec<String>,
    zip: Option<zip::ZipArchive<Cursor<Vec<u8>>>>,
    entries: HashMap<String, usize>,
    urls: HashMap<String, String>,
    db: BTreeMap<String, Rec>,
    key: String,
    cur_pos: usize,
    max_read: isize,
    prev_max: isize,
    ready: bool,
    title: String,
    in_chat: bool,
    armed: bool,
    els: Vec<HtmlElement>,
    observer: Option<IntersectionObserver>,
    save_t: Option<i32>,
    scroll_t: Option<i32>,
    toast_t: Option<i32>,
}

thread_local! { static APP: RefCell<App> = RefCell::new(App::default()); }

fn with<R>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|a| f(&mut a.borrow_mut()))
}

fn cur_rec(a: &mut App) -> &mut Rec {
    let k = a.key.clone();
    a.db.entry(k).or_default()
}

// ───────────────────────── dom helpers ─────────────────────────

fn win() -> Window {
    web_sys::window().expect("no window")
}
fn doc() -> web_sys::Document {
    win().document().expect("no document")
}
fn el(id: &str) -> HtmlElement {
    doc().get_element_by_id(id).unwrap_or_else(|| panic!("missing #{id}")).unchecked_into()
}
fn set_html(id: &str, h: &str) {
    el(id).set_inner_html(h);
}
fn set_text(id: &str, t: &str) {
    el(id).set_text_content(Some(t));
}
fn set_hidden(id: &str, hidden: bool) {
    let _ = el(id).class_list().toggle_with_force("hidden", hidden);
}
fn set_display(id: &str, v: &str) {
    let _ = el(id).style().set_property("display", v);
}
fn on(id: &str, ev: &str, f: impl FnMut(Event) + 'static) {
    let c = Closure::<dyn FnMut(Event)>::new(f);
    el(id).add_event_listener_with_callback(ev, c.as_ref().unchecked_ref()).ok();
    c.forget();
}
fn timeout(ms: i32, f: impl FnOnce() + 'static) -> i32 {
    let c = Closure::once_into_js(f);
    win().set_timeout_with_callback_and_timeout_and_arguments_0(c.unchecked_ref(), ms).unwrap_or(0)
}
fn target(e: &Event) -> Option<Element> {
    e.target().and_then(|t| t.dyn_into::<Element>().ok())
}
fn closest(e: &Element, sel: &str) -> Option<Element> {
    e.closest(sel).ok().flatten()
}
fn now() -> f64 {
    js_sys::Date::now()
}
fn fmt_ts(t: Option<f64>) -> String {
    match t {
        None => "—".into(),
        Some(t) => {
            let o = Object::new();
            for (k, v) in [("day", "numeric"), ("month", "short"), ("hour", "2-digit"), ("minute", "2-digit")] {
                let _ = Reflect::set(&o, &k.into(), &v.into());
            }
            js_sys::Date::new(&JsValue::from_f64(t)).to_locale_string("en-GB", &o).into()
        }
    }
}

fn ls_get(k: &str) -> Option<String> {
    win().local_storage().ok().flatten().and_then(|s| s.get_item(k).ok().flatten())
}
fn ls_set(k: &str, v: &str) {
    if let Some(s) = win().local_storage().ok().flatten() {
        let _ = s.set_item(k, v);
    }
}

fn load_db() {
    let mut db = BTreeMap::new();
    if let Some(raw) = ls_get(STORE) {
        if let Ok(m) = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&raw) {
            for (k, v) in m {
                if let Ok(r) = serde_json::from_value::<Rec>(v) {
                    db.insert(k, r);
                }
            }
        }
    }
    with(|a| a.db = db);
}
fn flush() {
    let s = with(|a| serde_json::to_string(&a.db).unwrap_or_else(|_| "{}".into()));
    ls_set(STORE, &s);
}

fn toast(t: &str) {
    let e = el("toast");
    e.set_text_content(Some(t));
    let _ = e.style().set_property("display", "block");
    if let Some(id) = with(|a| a.toast_t.take()) {
        win().clear_timeout_with_handle(id);
    }
    let id = timeout(4200, || set_display("toast", "none"));
    with(|a| a.toast_t = Some(id));
}

fn set_theme(t: &str) {
    let _ = doc().document_element().unwrap().set_attribute("data-theme", t);
    ls_set("wcr.theme", t);
    native_bar(t);
}

/// In the Android app, colour the system status bar to match the theme (no-op in a browser).
fn native_bar(theme: &str) {
    let Ok(cap) = Reflect::get(&win(), &"Capacitor".into()) else { return };
    if cap.is_undefined() || cap.is_null() {
        return;
    }
    let Ok(plugins) = Reflect::get(&cap, &"Plugins".into()) else { return };
    if plugins.is_undefined() || plugins.is_null() {
        return;
    }
    let Ok(sb) = Reflect::get(&plugins, &"StatusBar".into()) else { return };
    if sb.is_undefined() || sb.is_null() {
        return;
    }
    let (color, style) = if theme == "light" { ("#FFF3F7", "LIGHT") } else { ("#12050C", "DARK") };
    for (m, k, v) in [("setBackgroundColor", "color", color), ("setStyle", "style", style)] {
        let o = Object::new();
        let _ = Reflect::set(&o, &k.into(), &v.into());
        if let Ok(f) = Reflect::get(&sb, &m.into()) {
            if let Some(f) = f.dyn_ref::<Function>() {
                let _ = f.call1(&sb, &o);
            }
        }
    }
}

// ───────────────────────── IndexedDB (saved ZIPs) ─────────────────────────

fn req_future(req: &IdbRequest) -> JsFuture {
    let r = req.clone();
    let p = js_sys::Promise::new(&mut move |res: Function, rej: Function| {
        let r_ok = r.clone();
        let ok = Closure::once_into_js(move |_e: Event| {
            let _ = res.call1(&JsValue::NULL, &r_ok.result().unwrap_or(JsValue::UNDEFINED));
        });
        let r_err = r.clone();
        let er = Closure::once_into_js(move |_e: Event| {
            let e = r_err.error().ok().flatten().map(JsValue::from).unwrap_or_else(|| JsValue::from_str("idb error"));
            let _ = rej.call1(&JsValue::NULL, &e);
        });
        r.set_onsuccess(Some(ok.unchecked_ref()));
        r.set_onerror(Some(er.unchecked_ref()));
    });
    JsFuture::from(p)
}

async fn idb() -> Result<IdbDatabase, JsValue> {
    let f = win().indexed_db()?.ok_or_else(|| JsValue::from_str("IndexedDB unavailable"))?;
    let req = f.open_with_u32("wcr-files", 1)?;
    let r2 = req.clone();
    let up = Closure::once_into_js(move |_e: Event| {
        if let Ok(res) = r2.result() {
            let db: IdbDatabase = res.unchecked_into();
            let _ = db.create_object_store("files");
        }
    });
    req.set_onupgradeneeded(Some(up.unchecked_ref()));
    let v = req_future(req.as_ref()).await?;
    Ok(v.unchecked_into())
}

async fn idb_put(key: &str, name: &str, blob: &Blob) -> Result<(), JsValue> {
    let db = idb().await?;
    let tx = db.transaction_with_str_and_mode("files", IdbTransactionMode::Readwrite)?;
    let st = tx.object_store("files")?;
    let o = Object::new();
    Reflect::set(&o, &"name".into(), &name.into())?;
    Reflect::set(&o, &"blob".into(), blob)?;
    Reflect::set(&o, &"saved".into(), &JsValue::from_f64(now()))?;
    req_future(&st.put_with_key(&o, &key.into())?).await?;
    Ok(())
}

async fn idb_get(key: &str) -> Option<(String, Blob)> {
    let db = idb().await.ok()?;
    let tx = db.transaction_with_str("files").ok()?;
    let st = tx.object_store("files").ok()?;
    let v = req_future(&st.get(&key.into()).ok()?).await.ok()?;
    if v.is_undefined() || v.is_null() {
        return None;
    }
    let name = Reflect::get(&v, &"name".into()).ok()?.as_string()?;
    let blob: Blob = Reflect::get(&v, &"blob".into()).ok()?.dyn_into().ok()?;
    Some((name, blob))
}

async fn idb_keys() -> Vec<String> {
    let Ok(db) = idb().await else { return vec![] };
    let Ok(tx) = db.transaction_with_str("files") else { return vec![] };
    let Ok(st) = tx.object_store("files") else { return vec![] };
    let Ok(req) = st.get_all_keys() else { return vec![] };
    match req_future(&req).await {
        Ok(v) => Array::from(&v).iter().filter_map(|k| k.as_string()).collect(),
        Err(_) => vec![],
    }
}

async fn idb_del(key: &str) {
    if let Ok(db) = idb().await {
        if let Ok(tx) = db.transaction_with_str_and_mode("files", IdbTransactionMode::Readwrite) {
            if let Ok(st) = tx.object_store("files") {
                if let Ok(r) = st.delete(&key.into()) {
                    let _ = req_future(&r).await;
                }
            }
        }
    }
}

// ───────────────────────── media (lazy blob URLs) ─────────────────────────

fn make_blob_url(bytes: &[u8], mime: &str) -> Option<String> {
    let parts = Array::new();
    parts.push(&Uint8Array::from(bytes));
    let bag = BlobPropertyBag::new();
    bag.set_type(mime);
    let blob = Blob::new_with_u8_array_sequence_and_options(&parts, &bag).ok()?;
    Url::create_object_url_with_blob(&blob).ok()
}

fn get_url(name: &str) -> Option<String> {
    let k = name.to_lowercase();
    with(|a| {
        if let Some(u) = a.urls.get(&k) {
            return Some(u.clone());
        }
        let idx = *a.entries.get(&k)?;
        let zip = a.zip.as_mut()?;
        let mut f = zip.by_index(idx).ok()?;
        let mut buf = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut buf).ok()?;
        drop(f);
        let url = make_blob_url(&buf, mime_for(&ext_of(&k)))?;
        a.urls.insert(k, url.clone());
        Some(url)
    })
}

fn init_observer() {
    let chat = el("chat");
    let init = IntersectionObserverInit::new();
    init.set_root(Some(&chat));
    init.set_root_margin("900px 0px");
    let cb = Closure::<dyn FnMut(Array, IntersectionObserver)>::new(move |entries: Array, obs: IntersectionObserver| {
        for e in entries.iter() {
            let e: IntersectionObserverEntry = e.unchecked_into();
            if e.is_intersecting() {
                let t = e.target();
                obs.unobserve(&t);
                let name = t.get_attribute("data-m").unwrap_or_default();
                if let Some(u) = get_url(&name) {
                    let _ = t.set_attribute("src", &u);
                }
            }
        }
    });
    if let Ok(o) = IntersectionObserver::new_with_options(cb.as_ref().unchecked_ref(), &init) {
        with(|a| a.observer = Some(o));
    }
    cb.forget();
}

// ───────────────────────── rendering ─────────────────────────

fn media_html(name: &str) -> String {
    let ext = ext_of(name);
    let n = esc(name);
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "gif" => format!("<img data-m=\"{n}\" alt=\"\">"),
        "mp4" | "3gp" | "mov" | "webm" => format!("<video data-m=\"{n}\" controls preload=\"metadata\" playsinline></video>"),
        "opus" | "ogg" | "m4a" | "mp3" | "aac" => format!("<audio data-m=\"{n}\" controls preload=\"none\"></audio>"),
        _ => format!("<div class=\"file\">📄 <a href=\"#\" data-dl=\"{n}\">{n}</a></div>"),
    }
}

fn chat_html(a: &App, me: &str) -> String {
    let multi = a.senders.len() > 2;
    let mut o = String::with_capacity(a.msgs.len() * 240 + 1024);
    let mut last_day = "";
    for (i, m) in a.msgs.iter().enumerate() {
        if a.prev_max >= 0 && i as isize == a.prev_max + 1 {
            o.push_str("<div class=\"mark\">📖 You read up to here last time · new below</div>");
        }
        if m.d != last_day {
            last_day = &m.d;
            o.push_str(&format!("<div class=\"day\">{}</div>", esc(&m.d)));
        }
        let clean = m.b.replace(INVIS, "");
        let Some(s) = &m.s else {
            o.push_str(&format!("<div class=\"sys x\" data-i=\"{i}\">{}</div>", esc(&clean)));
            continue;
        };
        let mine = s == me;
        o.push_str(&format!("<div class=\"m {} x\" data-i=\"{i}\">", if mine { "me" } else { "th" }));
        if !mine && multi {
            o.push_str(&format!("<div class=\"who\" style=\"color:{}\">{}</div>", color_for(s), esc(s)));
        }
        let mut rest = clean.clone();
        let mut shown = false;
        if let Some(name) = find_media(&clean) {
            if a.entries.contains_key(&name.to_lowercase()) {
                o.push_str(&media_html(&name));
                rest = strip_attachment(&clean, &name);
                shown = true;
            }
        }
        if !shown && clean.to_ascii_lowercase().contains("media omitted") {
            o.push_str("<div class=\"file\">📷 Media not included in this export</div>");
            rest.clear();
        }
        if !rest.is_empty() {
            o.push_str(&format!("<div class=\"t\">{}</div>", linkify(&rest)));
        }
        o.push_str(&format!("<span class=\"tm\">{}{}</span></div>", esc(&m.t), if mine { " ✓✓" } else { "" }));
    }
    o
}

fn render() {
    let me = sel("me").value();
    let html = with(|a| chat_html(a, &me));
    let chat = el("chat");
    chat.set_inner_html(&html);
    let mut v = Vec::new();
    if let Ok(list) = chat.query_selector_all(".x") {
        for i in 0..list.length() {
            if let Some(n) = list.item(i) {
                v.push(n.unchecked_into::<HtmlElement>());
            }
        }
    }
    let media = chat.query_selector_all("[data-m]").ok();
    with(|a| {
        a.els = v;
        if let (Some(o), Some(media)) = (&a.observer, media) {
            o.disconnect();
            for i in 0..media.length() {
                if let Some(n) = media.item(i) {
                    o.observe(&n.unchecked_into::<Element>());
                }
            }
        }
    });
}

fn sel(id: &str) -> HtmlSelectElement {
    el(id).unchecked_into()
}

// ───────────────────────── progress / resume ─────────────────────────

fn locate(sigs: &[String], a: Option<&Anchor>) -> Option<usize> {
    let a = a?;
    if sigs.is_empty() {
        return None;
    }
    if sigs.get(a.i) == Some(&a.sig) {
        return Some(a.i);
    }
    let mut best: Option<(usize, usize)> = None;
    for (i, s) in sigs.iter().enumerate() {
        if *s == a.sig {
            let d = i.abs_diff(a.i);
            if best.map_or(true, |(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
    }
    Some(best.map(|b| b.0).unwrap_or_else(|| a.i.min(sigs.len() - 1)))
}

fn anchor(a: &App, i: isize) -> Option<Anchor> {
    if i >= 0 && (i as usize) < a.msgs.len() {
        Some(Anchor { i: i as usize, sig: a.sigs[i as usize].clone() })
    } else {
        None
    }
}

fn msg_date(a: &App, i: isize) -> String {
    if i >= 0 && (i as usize) < a.msgs.len() {
        format!("{} {}", a.msgs[i as usize].d, a.msgs[i as usize].t)
    } else {
        "—".into()
    }
}

fn jump_to(i: usize) {
    let top = with(|a| {
        if a.els.is_empty() {
            return None;
        }
        Some(a.els[i.min(a.els.len() - 1)].offset_top())
    });
    if let Some(t) = top {
        el("chat").set_scroll_top((t - 8).max(0));
    }
}

fn visible_range() -> Option<(usize, usize)> {
    let chat = el("chat");
    let top = chat.scroll_top();
    let bot = top + chat.client_height();
    with(|a| {
        let n = a.els.len();
        if n == 0 {
            return None;
        }
        let (mut lo, mut hi, mut first) = (0usize, n as isize - 1, 0usize);
        let mut l = lo as isize;
        while l <= hi {
            let mid = ((l + hi) / 2) as usize;
            let e = &a.els[mid];
            if e.offset_top() + e.offset_height() > top + 4 {
                first = mid;
                hi = mid as isize - 1;
            } else {
                l = mid as isize + 1;
            }
        }
        lo = first;
        let (mut l, mut h, mut last) = (lo as isize, n as isize - 1, first);
        while l <= h {
            let mid = ((l + h) / 2) as usize;
            if a.els[mid].offset_top() < bot - 16 {
                last = mid;
                l = mid as isize + 1;
            } else {
                h = mid as isize - 1;
            }
        }
        Some((first, last))
    })
}

fn track() {
    if !with(|a| a.ready && a.in_chat && !a.els.is_empty()) {
        return;
    }
    let Some((f, l)) = visible_range() else { return };
    with(|a| {
        a.cur_pos = f;
        if l as isize > a.max_read {
            a.max_read = l as isize;
        }
        let (p, m) = (anchor(a, a.cur_pos as isize), anchor(a, a.max_read));
        let r = cur_rec(a);
        r.pos = p;
        r.max = m;
        r.last = Some(now());
    });
    update_status();
    if let Some(id) = with(|a| a.save_t.take()) {
        win().clear_timeout_with_handle(id);
    }
    let id = timeout(400, flush);
    with(|a| a.save_t = Some(id));
}

fn update_status() {
    let (sub, pct) = with(|a| {
        let total = a.msgs.len();
        let pc = if total > 0 { ((a.max_read + 1) as f64 / total as f64 * 100.0).round() as i64 } else { 0 };
        let opens = cur_rec(a).opens;
        (format!("{}/{} read · {}% · {}×", a.max_read + 1, total, pc, opens), format!("Msg {} · {}%", a.cur_pos + 1, pc))
    });
    set_text("sub", &sub);
    set_text("pct", &pct);
}

fn start_reading() {
    let (resumed, pos, line) = with(|a| {
        a.ready = false;
        let opens = cur_rec(a).opens;
        let p = a.cur_pos;
        (opens > 1 && p > 0, p, format!("▶ Continuing from message {} · {}", p + 1, msg_date(a, p as isize)))
    });
    jump_to(pos);
    timeout(300, move || jump_to(pos));
    timeout(900, move || {
        jump_to(pos);
        with(|a| a.ready = true);
        track();
    });
    if resumed {
        toast(&line);
    }
    set_display("pct", "block");
    update_status();
}

// ───────────────────────── views ─────────────────────────

fn show_home() {
    track();
    flush();
    with(|a| {
        a.ready = false;
        a.in_chat = false;
    });
    set_hidden("home", false);
    set_hidden("chat", true);
    for id in ["homeBtn", "me"] {
        set_hidden(id, true);
    }
    set_tab("tabChats");
    set_display("pct", "none");
    set_display("toast", "none");
    set_text("av", "🔥");
    set_text("title", "After Dark");
    set_text("sub", "Private · on your device");
    render_lib();
}

fn show_chat_view() {
    with(|a| a.in_chat = true);
    set_hidden("home", true);
    set_hidden("chat", false);
    for id in ["homeBtn", "me"] {
        set_hidden(id, false);
    }
    set_tab("tabReader");
}

/// Highlights the active bottom tab; the Reader tab is dimmed until a chat has been opened.
fn set_tab(active: &str) {
    for t in ["tabChats", "tabReader"] {
        let _ = el(t).class_list().toggle_with_force("on", t == active);
    }
    let empty = with(|a| a.msgs.is_empty());
    let _ = el("tabReader").class_list().toggle_with_force("off", empty);
}

fn go_home() {
    if !with(|a| a.in_chat) {
        return;
    }
    let in_hist = win()
        .history()
        .ok()
        .and_then(|h| h.state().ok())
        .and_then(|s| Reflect::get(&s, &"v".into()).ok())
        .and_then(|v| v.as_string())
        .as_deref()
        == Some("chat");
    if in_hist {
        let _ = win().history().unwrap().back();
    } else {
        show_home();
    }
}

fn go_reader() {
    if with(|a| a.in_chat) {
        return;
    }
    if with(|a| a.msgs.is_empty()) {
        toast("Open a chat first — tap the + button");
        return;
    }
    let (title, p) = with(|a| (a.title.clone(), a.cur_pos));
    set_text("title", &title);
    set_text("av", &title.trim().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into()));
    show_chat_view();
    jump_to(p);
    timeout(150, move || {
        jump_to(p);
        with(|a| a.ready = true);
        track();
    });
    set_display("pct", "block");
    update_status();
    push_chat_state();
}

fn settings_html() -> String {
    let light = doc().document_element().and_then(|e| e.get_attribute("data-theme")).as_deref() == Some("light");
    format!(
        "<h3>Settings</h3><div class=\"sec2\">Appearance</div>\
         <div class=\"seg\"><button data-act=\"theme-dark\" class=\"{d}\">🌙 Velvet</button>\
         <button data-act=\"theme-light\" class=\"{l}\">☀️ Blush</button></div>\
         <div class=\"sec2\">About</div><div class=\"grp\">\
         <div class=\"li\"><span>After Dark</span><small>Rust + WebAssembly</small></div>\
         <div class=\"li\"><span>Privacy</span><small>Everything stays on this device</small></div>\
         <a class=\"li\" href=\"https://github.com/tra101k\" target=\"_blank\" rel=\"noopener\"><span>From</span><small>tra101k ›</small></a></div>\
         <div class=\"row\"><button class=\"g\" data-act=\"close\">Done</button></div>",
        d = if light { "" } else { "on" },
        l = if light { "on" } else { "" },
    )
}

fn open_settings() {
    set_html("infoBox", &settings_html());
    set_display("info", "flex");
}

fn render_lib() {
    spawn_local(async {
        let files = idb_keys().await;
        let (html, empty) = with(|a| {
            let mut keys: HashSet<String> = a.db.keys().cloned().collect();
            keys.extend(files.iter().cloned());
            let mut list: Vec<(String, Rec, bool)> =
                keys.into_iter().map(|k| (k.clone(), a.db.get(&k).cloned().unwrap_or_default(), files.contains(&k))).collect();
            list.sort_by(|x, y| y.1.last.unwrap_or(0.0).partial_cmp(&x.1.last.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
            let empty = list.is_empty();
            let mut h = String::new();
            for (idx, (k, r, has)) in list.iter().enumerate() {
                let pc = match (&r.max, r.total) {
                    (Some(m), t) if t > 0 => ((m.i + 1) as f64 / t as f64 * 100.0).round() as i64,
                    _ => 0,
                };
                let nm = if r.name.is_empty() { k.clone() } else { r.name.clone() };
                let ini = nm.trim().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into());
                h.push_str(&format!(
                    "<div class=\"card\" data-k=\"{k}\" data-has=\"{has}\" style=\"animation-delay:{delay}ms\">\
                     <div class=\"av\">{ini}</div><div class=\"ci\"><b>{nm}{tag}</b>\
                     <small>{pc}% read · opened {opens}× · {last}</small><div class=\"bar\"><i style=\"width:{pc}%\"></i></div></div>\
                     <button class=\"x\" title=\"Remove\">✕</button></div>",
                    k = esc(k),
                    has = if *has { 1 } else { 0 },
                    delay = idx * 60,
                    ini = esc(&ini),
                    nm = esc(&nm),
                    tag = if *has { "" } else { "<span class=\"tagn\">re-add ZIP</span>" },
                    pc = pc,
                    opens = r.opens.max(1),
                    last = fmt_ts(r.last),
                ));
            }
            (h, empty)
        });
        set_html("lib", &html);
        set_hidden("libWrap", empty);
    });
}

fn push_chat_state() {
    let h = win().history().ok();
    let Some(h) = h else { return };
    let st = Object::new();
    let _ = Reflect::set(&st, &"v".into(), &"chat".into());
    let already = h.state().ok().and_then(|s| Reflect::get(&s, &"v".into()).ok()).and_then(|v| v.as_string()).as_deref() == Some("chat");
    if already {
        let _ = h.replace_state_with_url(&st, "", None);
    } else {
        let _ = h.push_state_with_url(&st, "", None);
    }
}

// ───────────────────────── opening a chat ─────────────────────────

async fn load_chat(blob: &Blob, name: &str) -> Result<(), String> {
    let buf = JsFuture::from(blob.array_buffer()).await.map_err(|_| "Couldn't read that file.".to_string())?;
    let bytes = Uint8Array::new(&buf).to_vec();
    let (text, zip, entries) = if name.to_lowercase().ends_with(".txt") {
        (String::from_utf8_lossy(&bytes).into_owned(), None, HashMap::new())
    } else {
        let mut z = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("This doesn't look like a valid ZIP ({e})."))?;
        let mut txt_idx = None;
        let mut entries = HashMap::new();
        for i in 0..z.len() {
            if let Ok(f) = z.by_index(i) {
                if f.is_dir() {
                    continue;
                }
                let base = f.name().rsplit('/').next().unwrap_or("").to_string();
                if base.to_lowercase().ends_with(".txt") {
                    if txt_idx.is_none() {
                        txt_idx = Some(i);
                    }
                } else {
                    entries.insert(base.to_lowercase(), i);
                }
            }
        }
        let ti = txt_idx.ok_or_else(|| "No .txt chat file found inside this ZIP.".to_string())?;
        let mut b = Vec::new();
        {
            let mut f = z.by_index(ti).map_err(|e| format!("Couldn't open the chat file ({e})."))?;
            f.read_to_end(&mut b).map_err(|e| format!("Couldn't read the chat file ({e})."))?;
        }
        (String::from_utf8_lossy(&b).into_owned(), Some(z), entries)
    };
    let msgs = parse(&text);
    if msgs.is_empty() {
        return Err("Couldn't read any messages from this file.".into());
    }
    let nm = nice_name(name);
    let (opts, me_def, title) = with(|a| {
        for (_, u) in a.urls.drain() {
            let _ = Url::revoke_object_url(&u);
        }
        let mut cnt: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for m in &msgs {
            if let Some(s) = &m.s {
                if seen.insert(s.clone()) {
                    cnt.push(s.clone());
                }
            }
        }
        let other = cnt.iter().find(|s| !nm.is_empty() && s.contains(nm.as_str())).or(cnt.first()).cloned().unwrap_or_default();
        let me_def = cnt.iter().find(|s| **s != other).or(cnt.first()).cloned().unwrap_or_default();
        let opts: String = cnt
            .iter()
            .map(|s| format!("<option{}>{}</option>", if *s == me_def { " selected" } else { "" }, esc(s)))
            .collect();
        a.sigs = msgs.iter().map(sig_of).collect();
        a.msgs = msgs;
        a.senders = cnt;
        a.zip = zip;
        a.entries = entries;
        let title = if nm.is_empty() { other } else { nm.clone() };
        a.title = title.clone();
        (opts, me_def, title)
    });
    set_html("me", &opts);
    // restore progress record
    let saved_me = with(|a| {
        a.key = norm_key(name);
        let old = a.db.get(&a.key).cloned();
        let mut rec = old.clone().unwrap_or(Rec { first: Some(now()), ..Default::default() });
        rec.prev_open = rec.last;
        rec.opens += 1;
        rec.last = Some(now());
        rec.total = a.msgs.len();
        rec.name = nice_name(name);
        let p = locate(&a.sigs, rec.pos.as_ref());
        let mx = locate(&a.sigs, rec.max.as_ref());
        a.cur_pos = if old.is_some() { p.unwrap_or(0) } else { 0 };
        a.max_read = if old.is_some() { mx.map(|x| x as isize).unwrap_or(-1) } else { -1 };
        a.prev_max = a.max_read;
        let saved = rec.me.clone().filter(|m| a.senders.contains(m));
        a.db.insert(a.key.clone(), rec);
        saved
    });
    let s = sel("me");
    s.set_value(saved_me.as_deref().unwrap_or(&me_def));
    let chosen = s.value();
    let key = with(|a| {
        cur_rec(a).me = Some(chosen);
        a.key.clone()
    });
    flush();
    ls_set("wcr.last", &key);
    set_text("title", &title);
    set_text("av", &title.trim().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into()));
    Ok(())
}

async fn open_chat(blob: Blob, name: String, from_store: bool) {
    set_display("loading", "flex");
    set_text("loadTxt", "Unlocking your chat…");
    set_html("errBox", "");
    match load_chat(&blob, &name).await {
        Ok(()) => {
            show_chat_view();
            render();
            start_reading();
            push_chat_state();
            if !from_store {
                let k = norm_key(&name);
                match idb_put(&k, &name, &blob).await {
                    Ok(()) => toast("💾 Saved on this device — it will reopen automatically"),
                    Err(_) => toast("Couldn't keep a saved copy — you'll need to pick the ZIP again next time"),
                }
            }
        }
        Err(e) => {
            show_home();
            set_html("errBox", &format!("<div class=\"err\">⚠️ {}</div>", esc(&e)));
        }
    }
    set_display("loading", "none");
    el("f").unchecked_into::<HtmlInputElement>().set_value("");
}

// ───────────────────────── stats sheet ─────────────────────────

fn info_html(a: &mut App) -> String {
    let total = a.msgs.len().max(1);
    let pc = ((a.max_read + 1) as f64 / total as f64 * 100.0).round() as i64;
    let (max_read, cur_pos) = (a.max_read, a.cur_pos as isize);
    let (md, cd) = (msg_date(a, max_read), msg_date(a, cur_pos));
    let r = cur_rec(a).clone();
    format!(
        "<h3>📊 {name}</h3><div class=\"bar\"><i style=\"width:{pc}%\"></i></div><small style=\"color:var(--sub)\">{pc}% read</small>\
         <table>\
         <tr><td>Total messages</td><td>{total}</td></tr>\
         <tr><td>Read up to</td><td>Message {mr}<br><small>{md}</small></td></tr>\
         <tr><td>You're at</td><td>Message {cp}<br><small>{cd}</small></td></tr>\
         <tr><td>Times opened</td><td>{opens}</td></tr>\
         <tr><td>First opened</td><td>{first}</td></tr>\
         <tr><td>Previously opened</td><td>{prev}</td></tr></table>\
         <div class=\"row\">\
         <button data-act=\"max\">📖 Furthest read</button><button class=\"g\" data-act=\"top\">⏮ Start</button>\
         <button class=\"g\" data-act=\"end\">⏭ Latest</button><button class=\"g\" data-act=\"close\">Close</button>\
         <button class=\"r\" data-act=\"reset\">🗑 Reset progress</button></div>",
        name = esc(&r.name),
        pc = pc,
        total = a.msgs.len(),
        mr = max_read + 1,
        md = esc(&md),
        cp = cur_pos + 1,
        cd = esc(&cd),
        opens = r.opens,
        first = fmt_ts(r.first),
        prev = fmt_ts(r.prev_open),
    )
}

fn open_info() {
    track();
    let h = with(|a| {
        a.armed = false;
        info_html(a)
    });
    set_html("infoBox", &h);
    set_display("info", "flex");
}

fn info_action(act: &str, btn: &Element) {
    match act {
        "close" => set_display("info", "none"),
        "theme-dark" | "theme-light" => {
            set_theme(if act == "theme-light" { "light" } else { "dark" });
            set_html("infoBox", &settings_html());
        }
        "max" | "top" | "end" => {
            set_display("info", "none");
            let i = match act {
                "max" => with(|a| a.max_read.max(0) as usize),
                "top" => 0,
                _ => with(|a| a.msgs.len().saturating_sub(1)),
            };
            jump_to(i);
            timeout(250, track);
        }
        "reset" => {
            if !with(|a| a.armed) {
                with(|a| a.armed = true);
                btn.set_text_content(Some("Sure? Tap again"));
                return;
            }
            with(|a| {
                a.max_read = -1;
                a.prev_max = -1;
                a.cur_pos = 0;
                let r = cur_rec(a);
                r.pos = None;
                r.max = None;
                r.opens = 1;
                r.first = Some(now());
                r.prev_open = None;
            });
            flush();
            set_display("info", "none");
            render();
            jump_to(0);
            track();
        }
        _ => {}
    }
}

// ───────────────────────── wiring ─────────────────────────

fn wire() {
    on("homeBtn", "click", |_| go_home());
    on("tabChats", "click", |_| {
        if with(|a| a.in_chat) {
            go_home();
        }
    });
    on("tabReader", "click", |_| go_reader());
    on("tabStats", "click", |_| {
        if with(|a| a.msgs.is_empty()) {
            toast("Open a chat first — tap the + button");
        } else {
            go_reader();
            open_info();
        }
    });
    on("tabSettings", "click", |_| open_settings());
    on("info", "click", |e| {
        let Some(t) = target(&e) else { return };
        if t.id() == "info" {
            set_display("info", "none");
            return;
        }
        if let Some(b) = closest(&t, "[data-act]") {
            if let Some(act) = b.get_attribute("data-act") {
                info_action(&act, &b);
            }
        }
    });
    on("f", "change", |_| {
        let inp: HtmlInputElement = el("f").unchecked_into();
        if let Some(f) = inp.files().and_then(|l| l.get(0)) {
            let name = f.name();
            spawn_local(open_chat(f.unchecked_into::<Blob>(), name, false));
        }
    });
    on("me", "change", |_| {
        let p = with(|a| a.cur_pos);
        let v = sel("me").value();
        with(|a| cur_rec(a).me = Some(v));
        render();
        jump_to(p);
        flush();
    });
    on("chat", "scroll", |_| {
        if let Some(id) = with(|a| a.scroll_t.take()) {
            win().clear_timeout_with_handle(id);
        }
        let id = timeout(150, track);
        with(|a| a.scroll_t = Some(id));
    });
    on("chat", "click", |e| {
        let Some(t) = target(&e) else { return };
        if t.tag_name() == "IMG" {
            if let Some(src) = t.get_attribute("src") {
                let _ = el("lbi").set_attribute("src", &src);
                set_display("lb", "flex");
            }
        }
        if let Some(dl) = closest(&t, "[data-dl]") {
            e.prevent_default();
            let name = dl.get_attribute("data-dl").unwrap_or_default();
            if let Some(u) = get_url(&name) {
                if let Ok(a) = doc().create_element("a") {
                    let a: HtmlAnchorElement = a.unchecked_into();
                    a.set_href(&u);
                    a.set_download(&name);
                    a.click();
                }
            }
        }
    });
    on("lb", "click", |_| set_display("lb", "none"));
    on("lib", "click", |e| {
        let Some(t) = target(&e) else { return };
        if let Some(x) = closest(&t, ".x") {
            let Some(card) = closest(&x, ".card") else { return };
            let k = card.get_attribute("data-k").unwrap_or_default();
            if x.get_attribute("data-arm").is_none() {
                let _ = x.set_attribute("data-arm", "1");
                x.set_text_content(Some("Delete?"));
                let _ = x.class_list().add_1("arm");
                let x2 = x.clone();
                timeout(3000, move || {
                    let _ = x2.remove_attribute("data-arm");
                    x2.set_text_content(Some("✕"));
                    let _ = x2.class_list().remove_1("arm");
                });
            } else {
                with(|a| {
                    a.db.remove(&k);
                });
                flush();
                spawn_local(async move {
                    idb_del(&k).await;
                    if ls_get("wcr.last").as_deref() == Some(k.as_str()) {
                        ls_set("wcr.last", "");
                    }
                    render_lib();
                });
            }
            return;
        }
        if let Some(card) = closest(&t, ".card") {
            let k = card.get_attribute("data-k").unwrap_or_default();
            if card.get_attribute("data-has").as_deref() != Some("1") {
                el("f").click();
                return;
            }
            spawn_local(async move {
                if let Some((name, blob)) = idb_get(&k).await {
                    open_chat(blob, name, true).await;
                }
            });
        }
    });
    let w = win();
    let pop = Closure::<dyn FnMut(Event)>::new(|_| {
        if with(|a| a.in_chat) {
            show_home();
        }
    });
    w.add_event_listener_with_callback("popstate", pop.as_ref().unchecked_ref()).ok();
    pop.forget();
    let hide = Closure::<dyn FnMut(Event)>::new(|_| {
        track();
        flush();
    });
    w.add_event_listener_with_callback("pagehide", hide.as_ref().unchecked_ref()).ok();
    doc().add_event_listener_with_callback("visibilitychange", hide.as_ref().unchecked_ref()).ok();
    hide.forget();
}

fn request_persist() {
    let nav = win().navigator();
    if let Ok(st) = Reflect::get(&nav, &"storage".into()) {
        if !st.is_undefined() {
            if let Ok(f) = Reflect::get(&st, &"persist".into()) {
                if let Some(f) = f.dyn_ref::<Function>() {
                    let _ = f.call0(&st);
                }
            }
        }
    }
}

fn register_sw() {
    let w = win();
    let loc = w.location();
    let proto = loc.protocol().unwrap_or_default();
    let host = loc.hostname().unwrap_or_default();
    if proto.starts_with("http") && host != "localhost" && !Reflect::has(&w, &"Capacitor".into()).unwrap_or(false) {
        let _ = w.navigator().service_worker().register("sw.js");
    }
}

async fn boot() {
    show_home();
    if let Some(last) = ls_get("wcr.last").filter(|s| !s.is_empty()) {
        if let Some((name, blob)) = idb_get(&last).await {
            open_chat(blob, name, true).await;
        }
    }
}

#[wasm_bindgen(start)]
pub fn main() {
    std::panic::set_hook(Box::new(|i| web_sys::console::error_1(&i.to_string().into())));
    load_db();
    set_theme(&ls_get("wcr.theme").unwrap_or_else(|| "dark".into()));
    init_observer();
    wire();
    request_persist();
    register_sw();
    spawn_local(boot());
}
