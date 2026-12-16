//! The proxy sees REST history before Phoenix builds its message rows. Receive only the
//! mentioned users' avatar hashes off the UI thread. Older proxies close this connection;
//! the normal gateway observer and default avatars still work without it.

use crate::ipc::{self, Msg, Read1};
use crate::log::Logger;
use phoecord_plugins::mention_avatars::{Avatars, shared_avatars};
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

fn receive(r: &mut impl BufRead, model: &Avatars) {
    while let Ok(Ok(Read1::Line(line))) = ipc::read_line(r) {
        let Ok(Msg::AvatarsPush { users }) = ipc::decode_line(&line) else {
            break;
        };
        #[cfg(not(test))]
        if !users.is_empty() {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| {
                Logger::from_env().log("mention_avatars: first history update from the proxy")
            });
        }
        for (user, hash) in users {
            model.learn(user, hash.as_deref());
        }
    }
}

fn subscribe() {
    let Ok(name) = crate::pipe::current_pipe_name() else {
        return;
    };
    let Ok(line) = ipc::encode_line(&Msg::AvatarsSub) else {
        return;
    };
    let model = shared_avatars();
    let mut delay = Duration::from_secs(1);
    loop {
        let began = std::time::Instant::now();
        if let Ok(mut stream) = crate::pipe::connect_waiting(&name)
            && stream
                .write_all(&line)
                .and_then(|()| stream.flush())
                .is_ok()
        {
            receive(&mut BufReader::new(stream), &model);
        }
        if began.elapsed() > Duration::from_secs(30) {
            delay = Duration::from_secs(1);
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_secs(30));
    }
}

pub(super) fn start(log: &Logger) {
    if let Err(e) = std::thread::Builder::new()
        .name("phoecord-avatars".into())
        .spawn(subscribe)
    {
        log.log(&format!("mention_avatars: no history thread ({e})"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_fills_the_loaders_model_without_changing_real_emoji() {
        let model = Avatars::default();
        let hash = "a_0123456789abcdef0123456789abcdef";
        let mut lines = ipc::encode_line(&Msg::AvatarsPush { users: Vec::new() }).unwrap();
        lines.extend(
            ipc::encode_line(&Msg::AvatarsPush {
                users: vec![(4, Some(hash.into())), (5, Some("untrusted".into()))],
            })
            .unwrap(),
        );
        receive(&mut lines.as_slice(), &model);
        assert_eq!(model.hash(5), None);
        assert_eq!(model.shown_url(4), None);
        model.show(4);
        assert!(model.shown_url(4).unwrap().contains(hash));
    }
}
