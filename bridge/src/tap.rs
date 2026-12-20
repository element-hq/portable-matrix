//! Wire logs, one file per protocol, for tailing during a demo: what the
//! bridge sent and received on each side, as it went over the wire (stanza
//! XML, RFC 822 mails, federation requests with their JSON).

use std::{fs::OpenOptions, io::Write, path::PathBuf, sync::OnceLock};

static DIR: OnceLock<PathBuf> = OnceLock::new();

#[derive(Clone, Copy)]
pub enum Proto {
    Matrix,
    Xmpp,
    Email,
    Atproto,
    Activitypub,
}

#[derive(Clone, Copy)]
pub enum Dir {
    In,
    Out,
}

pub fn init(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).ok();
    DIR.set(dir.to_path_buf()).ok();
}

/// Bodies longer than this are cut (Welcomes carry whole MLS trees).
const CUT: usize = 3000;

/// Append one entry: a coloured header line, the wire bytes, a blank line.
pub fn log(proto: Proto, dir: Dir, title: &str, body: &str) {
    let Some(root) = DIR.get() else { return };
    let (name, colour) = match proto {
        Proto::Matrix => ("matrix", "32"),
        Proto::Xmpp => ("xmpp", "35"),
        Proto::Email => ("email", "33"),
        Proto::Atproto => ("atproto", "36"),
        Proto::Activitypub => ("activitypub", "34"),
    };
    let arrow = match dir {
        Dir::In => "<<< in ",
        Dir::Out => ">>> out",
    };
    let now = clock();
    let shown = if body.len() > CUT {
        let end = (0..=CUT).rev().find(|i| body.is_char_boundary(*i)).unwrap_or(0);
        format!("{}\x1b[2m… [{} bytes in all]\x1b[0m", &body[..end], body.len())
    } else {
        body.to_owned()
    };
    let entry = format!("\x1b[1;{colour}m━━ {now} {arrow}  {title}\x1b[0m\n{shown}\n\n");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(root.join(format!("{name}.log"))) {
        let _ = f.write_all(entry.as_bytes());
    }
}

/// `HH:MM:SS.mmm`, UTC.
fn clock() -> String {
    let ms = crate::keys::now_ms();
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}.{:03}", (s / 3600) % 24, (s / 60) % 60, s % 60, ms % 1000)
}
