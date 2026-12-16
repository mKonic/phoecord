//! The gateway websocket: PhoeCord sits between client and Discord, decodes each payload, lets plugins
//! change it and re-encodes it with the client's own encoding and compression.

use crate::Proxy;
use crate::codec::{Codec, Compression, Deflater, Encoding, Inflater};
use crate::rest::{Body, empty};
use crate::timing;
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use phoecord_core::Val;
use rustls::pki_types::ServerName;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::{Bytes, Message};

pub fn is_upgrade(req: &Request<Incoming>) -> bool {
    req.headers()
        .get(header::UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

/// Headers worth passing on to Discord when opening the real gateway connection.
const FORWARD: &[header::HeaderName] = &[
    header::USER_AGENT,
    header::ORIGIN,
    header::ACCEPT_LANGUAGE,
    header::COOKIE,
];

pub async fn upgrade(
    app: Arc<Proxy>,
    req: Request<Incoming>,
    host: String,
) -> Result<Response<Body>> {
    let key = req
        .headers()
        .get(header::SEC_WEBSOCKET_KEY)
        .context("websocket upgrade without a key")?;
    let accept = derive_accept_key(key.as_bytes());
    let pq = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let codec = Codec::from_query(req.uri().query().unwrap_or(""));

    let mut up_req = format!("wss://{host}{pq}").into_client_request()?;
    for h in FORWARD {
        if let Some(v) = req.headers().get(h) {
            up_req.headers_mut().insert(h.clone(), v.clone());
        }
    }
    let tcp = crate::egress::connect(app.upstream_route()?.as_ref(), &host, 443).await?;
    tcp.set_nodelay(true).ok();
    let tls = tokio_rustls::TlsConnector::from(app.upstream_tls.clone())
        .connect(ServerName::try_from(host.clone())?, tcp)
        .await?;
    let (upstream, _) = tokio_tungstenite::client_async(up_req, tls)
        .await
        .context("gateway handshake")?;

    tokio::spawn(async move {
        let upgraded = match hyper::upgrade::on(req).await {
            Ok(u) => u,
            Err(e) => return tracing::warn!("client websocket upgrade failed: {e}"),
        };
        let client =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await;
        let result = match codec {
            Ok(c) if app.gateway_active() => bridge(app, client, upstream, c).await,
            Ok(_) => passthrough(client, upstream).await,
            Err(e) => {
                tracing::warn!("{e:#}; passing the gateway through untouched");
                passthrough(client, upstream).await
            }
        };
        if let Err(e) = result {
            tracing::debug!("gateway connection ended: {e:#}");
        }
    });

    let mut r = Response::new(empty());
    *r.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let h = r.headers_mut();
    h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    h.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    h.insert(
        header::SEC_WEBSOCKET_ACCEPT,
        HeaderValue::from_str(&accept)?,
    );
    Ok(r)
}

async fn passthrough<C, U>(client: WebSocketStream<C>, upstream: WebSocketStream<U>) -> Result<()>
where
    C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    U: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut c_tx, mut c_rx) = client.split();
    let (mut u_tx, mut u_rx) = upstream.split();
    loop {
        tokio::select! {
            m = u_rx.next() => match m {
                Some(Ok(m @ (Message::Text(_) | Message::Binary(_) | Message::Close(_)))) => {
                    let close = m.is_close();
                    c_tx.send(m).await?;
                    if close { break }
                }
                Some(Ok(_)) => {}
                _ => break,
            },
            m = c_rx.next() => match m {
                Some(Ok(m @ (Message::Text(_) | Message::Binary(_) | Message::Close(_)))) => {
                    let close = m.is_close();
                    u_tx.send(m).await?;
                    if close { break }
                }
                Some(Ok(_)) => {}
                _ => break,
            },
        }
    }
    let _ = c_tx.close().await;
    let _ = u_tx.close().await;
    Ok(())
}

/// Time since `at`, and move `at` to now.
/// What goes to the client for one dispatch: `None` for the frame as it came, else the payloads
/// to encode. The plugins' local payloads (`Host::emit_dispatch`) follow the frame, and go even
/// when the chain dropped it: a plugin that swallows a frame it asked for (ServerInfo's member
/// chunks, for one) may answer with a local message from the same event.
fn to_client(drop: bool, reencode: bool, payload: Val, extra: Vec<Val>) -> Option<Vec<Val>> {
    if drop {
        Some(extra)
    } else if !reencode && extra.is_empty() {
        None
    } else {
        Some(std::iter::once(payload).chain(extra).collect())
    }
}

fn lap(at: &mut Instant) -> Duration {
    let now = Instant::now();
    let d = now - *at;
    *at = now;
    d
}

/// Turn a payload into a websocket message the way this connection expects it.
fn frame(codec: Codec, deflater: Option<&mut Deflater>, plain: Vec<u8>) -> Result<Message> {
    if let (Some(d), true) = (deflater, codec.compression != Compression::None) {
        return Ok(Message::Binary(Bytes::from(d.push(&plain)?)));
    }
    Ok(match codec.encoding {
        Encoding::Json => {
            Message::text(String::from_utf8(plain).context("gateway JSON is not UTF-8")?)
        }
        Encoding::Etf => Message::Binary(Bytes::from(plain)),
    })
}

pub async fn bridge<C, U>(
    app: Arc<Proxy>,
    client: WebSocketStream<C>,
    upstream: WebSocketStream<U>,
    codec: Codec,
) -> Result<()>
where
    C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    U: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    tracing::info!(
        "gateway connected ({:?}, {:?})",
        codec.encoding,
        codec.compression
    );
    let (mut c_tx, mut c_rx) = client.split();
    let (mut u_tx, mut u_rx) = upstream.split();
    let mut inflater = Inflater::new(codec.compression)?;
    let mut deflater = Deflater::new(codec.compression)?;
    let mut reloads = app.reloads.subscribe();
    let mut locals = app.locals.subscribe();
    let send_codec = Codec {
        encoding: codec.encoding,
        compression: Compression::None,
    };
    // The newest presence update the client sent, and which plugins were on when it went out:
    // when the set changes (config reload) it is replayed through the chain, so a switch applies at once.
    let mut last_presence: Option<Val> = None;
    // The account of this connection (its IDENTIFY token, then its READY): the client may hold
    // several accounts, each with its own connection through this proxy.
    let mut session: Option<u64> = None;
    let mut active = app.chain.enabled_ids();
    // Payloads plugins queue outside a gateway frame (REST events, timers) arrive here while this
    // connection is the newest one (a voice state: while it is the one the client sent its own on);
    // `live` unregisters it when the bridge ends.
    let (live, mut live_rx) = app.live.register();

    loop {
        tokio::select! {
            m = u_rx.next() => {
                let data = match m {
                    Some(Ok(Message::Binary(b))) => b,
                    Some(Ok(Message::Text(t))) => Bytes::from(t),
                    Some(Ok(Message::Close(f))) => { let _ = c_tx.send(Message::Close(f)).await; break }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(e.into()),
                    None => break,
                };
                let mut t = timing::Dispatch::default();
                let mut at = Instant::now();
                let Some(plain) = inflater.push(&data)? else { continue };
                t.inflate = lap(&mut at);
                let mut sends = Vec::new();
                let mut name = None;
                let size = plain.len();
                let out: Vec<Vec<u8>> = match codec.decode(&plain) {
                    Ok(v) => {
                        t.decode = lap(&mut at);
                        name = v.str_at(&["t"]).map(str::to_string);
                        app.stats.decoded.fetch_add(1, Ordering::Relaxed);
                        app.record(codec, &v);
                        if name.as_deref() == Some("READY") {
                            session = v.id_at(&["d", "user", "id"]).or(session);
                        }
                        let d = app.on_dispatch_as(session, v);
                        if name.as_deref() == Some("READY") && !app.engine.missing_guilds().is_empty() {
                            app.complete_missing_guilds();
                        }
                        t.chain = lap(&mut at);
                        sends = d.sends;
                        let out = match to_client(d.drop, d.changed || app.force_decode, d.payload, d.extra) {
                            None => vec![plain],
                            Some(payloads) => payloads.iter().map(|p| codec.encode(p)).collect(),
                        };
                        t.encode = lap(&mut at);
                        out
                    }
                    Err(e) => {
                        app.stats.undecodable.fetch_add(1, Ordering::Relaxed);
                        tracing::debug!("undecodable gateway payload passed through: {e:#}");
                        vec![plain]
                    }
                };
                for p in out {
                    let f = frame(codec, Some(&mut deflater), p)?;
                    t.encode += lap(&mut at);
                    c_tx.send(f).await?;
                    t.write += lap(&mut at);
                }
                if let Some(name) = name {
                    timing::dispatch(&name, size, &t);
                }
                for v in app.chain_queued(sends) {
                    u_tx.send(frame(send_codec, None, send_codec.encode(&v))?).await?;
                }
            }
            m = c_rx.next() => {
                let (data, text) = match m {
                    Some(Ok(Message::Text(t))) => (Bytes::from(t), true),
                    Some(Ok(Message::Binary(b))) => (b, false),
                    Some(Ok(Message::Close(f))) => { let _ = u_tx.send(Message::Close(f)).await; break }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(e.into()),
                    None => break,
                };
                let mut sends = Vec::new();
                let msg = match send_codec.decode(&data) {
                    Ok(mut v) => {
                        match v.get("op").and_then(Val::as_i64) {
                            Some(3) => last_presence = Some(v.clone()),
                            Some(4) => live.mark_voice(),
                            _ => {}
                        }
                        session = phoecord_transport::identify_account(&v).or(session);
                        let r = app.on_send_as(session, &mut v);
                        sends = r.sends;
                        if r.drop {
                            None
                        } else if r.changed {
                            Some(frame(send_codec, None, send_codec.encode(&v))?)
                        } else if text {
                            Some(Message::text(String::from_utf8_lossy(&data).into_owned()))
                        } else {
                            Some(Message::Binary(data))
                        }
                    }
                    Err(_) if text => Some(Message::text(String::from_utf8_lossy(&data).into_owned())),
                    Err(_) => Some(Message::Binary(data)),
                };
                if let Some(msg) = msg {
                    u_tx.send(msg).await?;
                }
                for v in app.chain_queued(sends) {
                    u_tx.send(frame(send_codec, None, send_codec.encode(&v))?).await?;
                }
            }
            Some(v) = live_rx.recv() => {
                // A plugin send from outside a frame, already through the Send chain.
                u_tx.send(frame(send_codec, None, send_codec.encode(&v))?).await?;
            }
            Ok(v) = locals.recv() => {
                // A payload a plugin made for this client alone (e.g. a slash command answer).
                c_tx.send(frame(codec, Some(&mut deflater), codec.encode(&v))?).await?;
            }
            Ok(()) = reloads.changed() => {
                let now = app.chain.enabled_ids();
                if now != active {
                    active = now;
                    if let Some(mut p) = last_presence.clone() {
                        let r = app.on_send_as(session, &mut p);
                        if !r.drop {
                            u_tx.send(frame(send_codec, None, send_codec.encode(&p))?).await?;
                            tracing::info!("status re-sent (plugins changed)");
                        }
                        for v in app.chain_queued(r.sends) {
                            u_tx.send(frame(send_codec, None, send_codec.encode(&v))?).await?;
                        }
                    }
                }
            }
        }
    }
    let _ = c_tx.close().await;
    let _ = u_tx.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::to_client;
    use phoecord_core::Val;

    fn v(text: &str) -> Val {
        Val::Str(text.to_owned())
    }

    #[test]
    fn a_dropped_frame_keeps_its_local_payloads() {
        assert_eq!(
            to_client(true, false, v("chunk"), vec![v("local")]),
            Some(vec![v("local")])
        );
        assert_eq!(
            to_client(true, true, v("chunk"), Vec::new()),
            Some(Vec::new())
        );
    }

    #[test]
    fn an_untouched_frame_goes_as_it_came_and_locals_follow_it() {
        assert_eq!(to_client(false, false, v("frame"), Vec::new()), None);
        assert_eq!(
            to_client(false, false, v("frame"), vec![v("local")]),
            Some(vec![v("frame"), v("local")])
        );
        assert_eq!(
            to_client(false, true, v("frame"), Vec::new()),
            Some(vec![v("frame")])
        );
    }
}
