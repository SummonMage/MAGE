/// Waits for the browser to come back to `path` on `listener`, says so in the tab, and
/// returns the full callback address.
pub(crate) async fn accept_callback(
    listener: &tokio::net::TcpListener,
    path: &str,
    name: &str,
) -> anyhow::Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut buffer = vec![0u8; 8192];
        let n = socket.read(&mut buffer).await?;
        let head = String::from_utf8_lossy(&buffer[..n]);
        let target = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/")
            .to_owned();
        if !target.starts_with(path) {
            // Browsers also ask for /favicon.ico and the like.
            let _ = socket
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await;
            continue;
        }
        let body = format!(
            "<!doctype html><meta charset=utf-8><title>mage</title>\
             <body style=\"font-family:sans-serif;padding:3em\">\
             <h2>Signed in to {name}</h2><p>You can close this tab and go back to mage.</p>"
        );
        let _ = socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await;
        let port = listener.local_addr()?.port();
        return Ok(format!("http://127.0.0.1:{port}{target}"));
    }
}
