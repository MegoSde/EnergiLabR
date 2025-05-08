// src/web/live.rs
use axum::{
    extract::ws::{WebSocketUpgrade, WebSocket, Message::Binary},
    response::IntoResponse,
};
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc::UnboundedSender};

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    clients: Arc<Mutex<Vec<UnboundedSender<Vec<u8>>>>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, clients))
}

async fn handle_socket(
    mut socket: WebSocket,
    clients: Arc<Mutex<Vec<UnboundedSender<Vec<u8>>>>>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();

    clients.lock().await.push(tx);

    while let Some(msg) = rx.recv().await {
        if socket.send(Binary(msg.into())).await.is_err() {
            println!("WebSocket send fejlede — lukker forbindelse.");
            break;
        }
    }

    clients.lock().await.retain(|t| !t.is_closed());
    println!("WebSocket klient afbrudt og fjernet");
}

