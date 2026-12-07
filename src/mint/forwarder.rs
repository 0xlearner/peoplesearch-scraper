//! A local, unauthenticated HTTP CONNECT proxy that chains to an upstream
//! authenticated HTTP proxy. Chrome answers proxy auth through CDP
//! interception, which doesn't reach out-of-process iframes (Cloudflare
//! Turnstile lives in one); with this forwarder Chrome never sees a 407.

use std::net::SocketAddr;

use anyhow::{bail, Context};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub struct Upstream {
    pub host: String,
    pub port: u16,
    /// `Basic base64(user:pass)`.
    pub authorization: String,
}

impl Upstream {
    /// The upstream for an authenticated HTTP proxy.
    pub fn from_proxy(proxy: &crate::proxy::ProxyConfig) -> Self {
        use base64::Engine as _;
        let credentials = format!(
            "{}:{}",
            proxy.username.as_deref().unwrap_or_default(),
            proxy.password.as_deref().unwrap_or_default()
        );
        Self {
            host: proxy.host.clone(),
            port: proxy.port,
            authorization: format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(credentials)
            ),
        }
    }
}

/// A running forwarder; stops accepting when dropped.
pub struct Forwarder {
    pub addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Forwarder {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Start a forwarder on 127.0.0.1 (see [`Forwarder::addr`]).
pub async fn spawn(upstream: Upstream) -> anyhow::Result<Forwarder> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let upstream = std::sync::Arc::new(upstream);
    let task = tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let upstream = upstream.clone();
            tokio::spawn(async move {
                if let Err(e) = handle(client, &upstream).await {
                    tracing::debug!("forwarder: {e:#}");
                }
            });
        }
    });
    Ok(Forwarder { addr, task })
}

async fn handle(mut client: TcpStream, upstream: &Upstream) -> anyhow::Result<()> {
    let head = read_head(&mut client).await?;
    let text = String::from_utf8_lossy(&head);
    let first = text.lines().next().unwrap_or_default().to_string();
    if !first.starts_with("CONNECT ") {
        client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n").await?;
        bail!("only CONNECT is supported: {first}");
    }
    let target = first.split_whitespace().nth(1).context("bad CONNECT line")?;

    let mut server = TcpStream::connect((upstream.host.as_str(), upstream.port)).await?;
    let request = format!(
        "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Authorization: {}\r\n\r\n",
        upstream.authorization
    );
    server.write_all(request.as_bytes()).await?;
    let reply = read_head(&mut server).await?;
    if !reply.starts_with(b"HTTP/1.1 200") && !reply.starts_with(b"HTTP/1.0 200") {
        client.write_all(&reply).await?;
        bail!("upstream refused CONNECT {target}");
    }
    client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
    tokio::io::copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

async fn read_head(stream: &mut TcpStream) -> anyhow::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await? == 0 {
            bail!("connection closed before headers ended");
        }
        buf.push(byte[0]);
        if buf.len() > 16 * 1024 {
            bail!("header too large");
        }
    }
    Ok(buf)
}
