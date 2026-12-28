//! The host without Wasmtime, for its size: an echo server that uses the
//! parts of tokio the host uses.

use futures::StreamExt as _;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    println!(
        "{}",
        serde_json::json!({ "address": listener.local_addr()?.to_string() })
    );
    let (tx, mut rx) = futures::channel::mpsc::channel::<Vec<u8>>(4);
    tokio::spawn(async move {
        while let Some(body) = rx.next().await {
            println!("{:x?}", Sha256::digest(&body));
        }
    });
    loop {
        let mut tx = tx.clone();
        tokio::select! {
            accepted = listener.accept() => {
                let (mut socket, _) = accepted?;
                tokio::spawn(async move {
                    let mut body = Vec::new();
                    socket.read_to_end(&mut body).await?;
                    socket.write_all(&body).await?;
                    Ok::<_, std::io::Error>(tx.try_send(body).is_ok())
                });
            }
            () = tokio::time::sleep(std::time::Duration::from_secs(60)) => return Ok(()),
        }
    }
}
