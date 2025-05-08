use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use gloo_net::websocket::{futures::WebSocket, Message};
use futures_util::{StreamExt, TryStreamExt};
use web_sys::{window, Document};
use wasm_bindgen::JsCast;
use prost::Message as ProstMessage;
use gloo_timers::callback::Timeout;
use std::cell::RefCell;
use futures_util::future::{AbortHandle, Abortable};

include!(concat!(env!("OUT_DIR"), "/live_data.rs"));

thread_local! {
    static WS_HANDLE: RefCell<Option<AbortHandle>> = RefCell::new(None);
}

#[wasm_bindgen(start)]
pub fn start() {
    let window = window().unwrap();
    let document = window.document().unwrap();

    if document.ready_state() == "complete" {
        setup_visibility_listeners();
        start_ws();
    } else {
        let closure = Closure::wrap(Box::new(move || {
            setup_visibility_listeners();
            start_ws();
        }) as Box<dyn Fn()>);

        window
            .add_event_listener_with_callback("DOMContentLoaded", closure.as_ref().unchecked_ref())
            .unwrap();

        closure.forget();
    }
}

fn setup_visibility_listeners() {
    let closure = Closure::wrap(Box::new(move || {
        let window = web_sys::window().unwrap();
        let document = window.document().unwrap();
        let doc = document.unchecked_ref::<web_sys::HtmlDocument>();

        match doc.visibility_state() {
            web_sys::VisibilityState::Hidden => {
                web_sys::console::log_1(&"WASM: page hidden, stopping WebSocket".into());
                stop_ws();
            }
            web_sys::VisibilityState::Visible => {
                web_sys::console::log_1(&"WASM: page visible, restarting WebSocket".into());
                start_ws();
            }
            _ => {}
        }
    }) as Box<dyn Fn()>);

    let window = web_sys::window().unwrap();
    window
        .add_event_listener_with_callback("visibilitychange", closure.as_ref().unchecked_ref())
        .unwrap();

    closure.forget();
}

#[wasm_bindgen]
pub fn start_ws() {
    stop_ws(); // sikrer vi ikke dobbeltstarter

    let (abort_handle, abort_reg) = AbortHandle::new_pair();
    WS_HANDLE.with(|ws| *ws.borrow_mut() = Some(abort_handle));

    spawn_local(async move {
        let _ = Abortable::new(connect_and_stream(), abort_reg).await;
    });
}

#[wasm_bindgen]
pub fn stop_ws() {
    WS_HANDLE.with(|ws| {
        if let Some(h) = ws.borrow_mut().take() {
            h.abort();
        }
    });
}

async fn connect_and_stream() {
    loop {
        web_sys::console::log_1(&"WASM: attempting to connect to /ws".into());

        match WebSocket::open("ws://localhost:3000/ws") {
            Ok(ws) => {
                web_sys::console::log_1(&"WASM: WebSocket opened".into());
                let mut ws = ws.into_stream();

                let filter = get_filter_device_id_from_dom();

                while let Some(Ok(Message::Bytes(bin))) = ws.next().await {
                    match LiveMeasurements::decode(bin.as_ref()) {
                        Ok(live) => {
                            for device in live.devices {
                                if let Some(ref wanted) = filter {
                                    if device.device_id != *wanted {
                                        continue;
                                    }
                                }

                                for (key, value) in device.measurements {
                                    update_dom_tree(&device.device_id, &key, value);
                                }
                            }
                        }
                        Err(err) => {
                            web_sys::console::log_1(
                                &format!("WASM: decode failed: {:?}", err).into(),
                            );
                        }
                    }
                }

                web_sys::console::log_1(&"WASM: WebSocket closed".into());
            }
            Err(err) => {
                web_sys::console::log_1(
                    &format!("WASM: WebSocket connection failed: {:?}", err).into(),
                );
            }
        }

        gloo_timers::future::sleep(std::time::Duration::from_secs(2)).await;
    }
}

fn get_filter_device_id_from_dom() -> Option<String> {
    let document = web_sys::window()?.document()?;
    let container = document.get_element_by_id("live-data")?;
    container
        .get_attribute("data-device-id")
        .filter(|s| !s.trim().is_empty())
}

fn sanitize(input: &str) -> String {
    input.replace(['.', ' ', '_', '-'], "")
}

fn update_dom_tree(device_id: &str, key: &str, value: f64) {
    let document: Document = match window().and_then(|w| w.document()) {
        Some(doc) => doc,
        None => return,
    };

    let container = match document.get_element_by_id("live-data") {
        Some(el) => el,
        None => return,
    };

    let device_domid = sanitize(device_id);
    let device_header_id = &device_domid;
    let device_ul_id = format!("device-{}", device_domid);
    let measurement_domid = format!("{}{}", device_domid, sanitize(key));

    if document.get_element_by_id(device_header_id).is_none() {
        let header = document.create_element("h3").unwrap();
        header.set_id(device_header_id);
        header.set_text_content(Some(device_id));
        container.append_child(&header).unwrap();

        let ul = document.create_element("ul").unwrap();
        ul.set_id(&device_ul_id);
        container.append_child(&ul).unwrap();
    }

    let device_ul = match document.get_element_by_id(&device_ul_id) {
        Some(el) => el,
        None => return,
    };

    if document.get_element_by_id(&measurement_domid).is_none() {
        let li = document.create_element("li").unwrap();

        let label = document.create_element("strong").unwrap();
        label.set_text_content(Some(key));
        li.append_child(&label).unwrap();

        let colon = document.create_text_node(": ");
        li.append_child(&colon).unwrap();

        let span = document.create_element("span").unwrap();
        span.set_id(&measurement_domid);
        span.set_class_name("live-measurement");
        span.set_text_content(Some("..."));
        li.append_child(&span).unwrap();

        device_ul.append_child(&li).unwrap();
    }

    if let Some(elem) = document.get_element_by_id(&measurement_domid) {
        elem.set_text_content(Some(&format!("{:.2}", value)));
        let _ = elem.class_list().add_1("heartbeat");

        let elem_clone = elem.clone();
        Timeout::new(500, move || {
            let _ = elem_clone.class_list().remove_1("heartbeat");
        })
        .forget();
    }
}

