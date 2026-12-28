//! The Mac that joins another one, and then stays connected to it.

use super::keep::{Records, Role};
use super::net::{closed, last_words, Endpoint, Id, Key, Not};
use super::wire::{self, code, hex, why, Cut, Greeting, Line, Lines, SHORT};
use super::{
    find, keep, number, words, Answered, Inner, Joining, Link, LinkState, Mode, NotJoined, State,
    Update,
};
use quinn::Connection;
use std::net::{SocketAddr, SocketAddrV4};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::{watch, Notify};
use tokio::time::{sleep, timeout};

/// For macOS to find a name on the network.
const FIND: Duration = Duration::from_secs(5);

/// The other Mac as the user entered it.
#[derive(Debug, Clone)]
struct There {
    host: String,
    port: u16,
}

impl Inner {
    /// A test copy also takes `localhost:<port>`, and only that.
    fn there(&self, typed: &str) -> Result<There, String> {
        if !self.with.real {
            let port = typed
                .strip_prefix("localhost:")
                .and_then(|p| p.parse().ok());
            if let Some(port) = port {
                return Ok(There {
                    host: typed.into(),
                    port,
                });
            }
        }
        let host = find::host(typed)?;
        let port = self.with.port;
        Ok(There { host, port })
    }

    async fn find(&self, t: &There) -> Result<Vec<SocketAddr>, find::NotFound> {
        let host = if t.host.starts_with("localhost:") {
            "localhost"
        } else {
            &t.host
        }
        .to_owned();
        let near = self.with.near;
        let look = tokio::task::spawn_blocking(move || find::look(&host, FIND, near));
        let at = look.await.unwrap_or(Err(find::NotFound::Nobody))?;
        let to = |a| SocketAddr::V4(SocketAddrV4::new(a, t.port));
        Ok(at.into_iter().map(to).collect())
    }

    /// Only for the attempt that the user has not given up since.
    fn joining(&self, no: u64, now: Joining) -> bool {
        let mut s = self.lock();
        let mine = s.joins == no && s.joining.is_some();
        if mine {
            s.joining = Some(now);
        }
        mine
    }
}

impl State {
    pub(super) fn stop_joining(&mut self) {
        self.joining = None;
        // The task that waits for it closes the connection.
        self.same = None;
    }

    fn has_joined(&self) -> Answered {
        let to = self.book().and_then(|b| b.records.as_ref());
        to.map_or(Answered::Over, |r| Answered::Already(r.name.clone()))
    }
}

impl Link {
    /// Join the Mac with this name. An error is for the field that it was typed into.
    pub fn join(&self, typed: &str) -> Result<(), String> {
        let i = &self.0;
        let there = i.there(typed)?;
        // Before the other Mac is asked anything, and without the lock: it can take a while.
        let first = !i.lock().is_joined();
        if let Some(own) = i.with.own.as_ref().filter(|_| first) {
            own.check().map_err(|e| words::own_records(&e))?;
        }
        let mut s = i.lock();
        let s = &mut *s;
        if !s.is_joined() && s.book().is_some_and(|b| !b.macs.is_empty()) {
            return Err(words::KEEPS_RECORDS.into());
        }
        let busy =
            s.leaving || matches!(&s.joining, Some(j) if !matches!(j, Joining::Failed { .. }));
        // Joined already: only one that does not get in any more may join again. One that cannot reach the other Mac may have been
        // removed there.
        let stuck = matches!(
            s.link,
            LinkState::Removed | LinkState::AnotherMac | LinkState::CannotReach
        );
        let may = match &s.mode {
            Mode::Normal | Mode::JoinAgain(_) => true,
            Mode::Known(b, _) => {
                b.role == Role::Joined && stuck || b.role == Role::Records && !s.listens()
            }
            Mode::Broken(_) => false,
        };
        if busy || !may || i.quits.load(SeqCst) {
            return Err("This Mac cannot join another one now".into());
        }
        let key = match &s.mode {
            Mode::Known(_, k) => k.clone(),
            _ => {
                i.on_disk(s, || keep::begin(&i.with.home, &(i.with.name)()))
                    .map_err(|e| e.to_string())?
                    .1
            }
        };
        s.joins += 1;
        s.put_away();
        s.joining = Some(Joining::Looking {
            host: there.host.clone(),
        });
        let (tx, same) = watch::channel(None);
        s.same = Some(tx);
        let (i, no) = (i.clone(), s.joins);
        self.0.spawn(async move {
            let host = there.host.clone();
            if let Err(why) = join(&i, no, there, key, same).await {
                i.joining(no, Joining::Failed { host, why });
            }
        });
        Ok(())
    }

    /// The user's answer: does the other Mac show this number?
    pub fn same_number(&self, compared: &str, yes: bool) -> Answered {
        let mut s = self.0.lock();
        let (name, number) = match s.joining.clone() {
            Some(Joining::Compare { name, number }) if number == compared => (name, number),
            // The user has said yes before, and takes it back.
            Some(Joining::Waiting { number, .. } | Joining::SettingAside { number, .. })
                if number == compared && !yes =>
            {
                s.stop_joining();
                return Answered::InTime;
            }
            // Joined with this very number, which the user says is another one.
            None if s.joined_by.as_deref() == Some(compared) => return s.has_joined(),
            _ => return Answered::Over,
        };
        if let Some(tx) = &s.same {
            let _ = tx.send(Some(yes));
        }
        s.joining = yes.then_some(Joining::Waiting { name, number });
        Answered::InTime
    }

    pub fn stop_joining(&self) -> Answered {
        let mut s = self.0.lock();
        if s.joining.is_none() {
            // It can have gone through just before. If there was nothing to stop, that is as the user wants it.
            return match s.has_joined() {
                Answered::Over => Answered::InTime,
                joined => joined,
            };
        }
        s.stop_joining();
        Answered::InTime
    }

    /// Back to normal mode, with this Mac's own records. The other Mac is told if it can be reached. It returns when that is done, and the
    /// tools stop meanwhile, so it can take most of a minute. After an error this Mac is joined as before.
    pub fn leave(&self) -> Result<(), String> {
        let i = &self.0;
        {
            let mut s = i.lock();
            if s.role() != Role::Joined || s.leaving {
                return Ok(());
            }
            s.leaving = true;
        }
        let mut done = Ok(());
        let mut write = || {
            done = i.own_records_again();
            done.is_ok()
        };
        let held = match &i.with.own {
            Some(own) => own.put_back(&mut write),
            None => {
                write();
                Ok(())
            }
        };
        i.lock().leaving = false;
        held.and(done)
    }
}

impl Inner {
    fn own_records_again(self: &Arc<Self>) -> Result<(), String> {
        let mut s = self.lock();
        let s = &mut *s;
        if s.role() != Role::Joined {
            // The app is ending.
            return Err("this Mac's settings cannot be used now".into());
        }
        let more = s.book().map(|b| b.more.clone()).unwrap_or_default();
        // The same key as before, unless that one is gone.
        let begun = self.on_disk(s, || keep::begin(&self.with.home, &(self.with.name)()));
        let (mut b, k) = begun.map_err(|e| e.to_string())?;
        b.more = more;
        b.no_archive();
        self.take_role(s, b, k).map_err(|e| e.to_string())?;
        s.old = None;
        self.settle(s);
        Ok(())
    }
}

/// The other Mac's key, from itself. Not to be trusted before two people have compared the number.
async fn greeting(at: &[SocketAddr]) -> Result<(Id, SocketAddr), NotJoined> {
    let mut why = NotJoined::Nobody;
    for a in at {
        let mut there = false;
        let ask = async {
            let mut c = tokio::net::TcpStream::connect(a).await?;
            there = true;
            let mut text = vec![];
            (&mut c).take(200).read_to_end(&mut text).await?;
            std::io::Result::Ok(text)
        };
        match timeout(Duration::from_secs(3), ask).await {
            Ok(Ok(text)) if !text.is_empty() => {
                let g: Option<Greeting> = serde_json::from_slice(&text).ok();
                let id = g.and_then(|g| wire::unhex(&g.millryte));
                match id.map(Id::from_bytes) {
                    Some(id) => return Ok((id, *a)),
                    None => why = NotJoined::Wrong,
                }
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                why = NotJoined::NotLetting;
            }
            // It is there and says nothing, because it is busy or has just stopped. Worth another try.
            _ if there => why = NotJoined::NotLetting,
            _ => {}
        }
    }
    Err(why)
}

async fn join(
    i: &Arc<Inner>,
    no: u64,
    there: There,
    key: Key,
    same: watch::Receiver<Option<bool>>,
) -> Result<(), NotJoined> {
    let at = i.find(&there).await.map_err(|e| match e {
        find::NotFound::Nobody => NotJoined::Nobody,
        find::NotFound::NotAllowed => NotJoined::NotAllowed,
    })?;
    let mut tries = 0;
    let (id, at) = loop {
        match greeting(&at).await {
            // The other user may have clicked just now, and its port takes a moment.
            Err(NotJoined::NotLetting) if tries < 16 => tries += 1,
            other => break other?,
        }
        sleep(Duration::from_millis(500)).await;
    };
    if id == key.public() {
        return Err(NotJoined::Itself);
    }
    let ep = i.endpoint(key.clone(), None).map_err(|e| {
        crate::tell!("millryte: no link to other Macs: {e}");
        NotJoined::Cut
    })?;
    let done = with(i, no, &ep, (id, at), &there, key, same).await;
    ep.close().await;
    done
}

async fn with(
    i: &Arc<Inner>,
    no: u64,
    ep: &Endpoint,
    (id, at): (Id, SocketAddr),
    there: &There,
    key: Key,
    mut same: watch::Receiver<Option<bool>>,
) -> Result<(), NotJoined> {
    let line = i.with.pace.line;
    let conn = ep.connect(id, &[at], wire::JOIN, line).await;
    let conn = conn.map_err(|e| match e {
        Not::NotNow => NotJoined::NotLetting,
        _ => NotJoined::Cut,
    })?;
    let said = steps(i, no, &conn, &there.host, id, key.public(), &mut same).await;
    let end = match said {
        Err(NotJoined::Cut) => last_words(&conn).await,
        _ => None,
    };
    let name = said.map_err(|e| match (e, end) {
        // What the other one says about it is better than that the line was cut.
        (NotJoined::Cut, Some(why::NOT_JOINING | why::NOT_APPROVED)) => NotJoined::NotLetting,
        (NotJoined::Cut, Some(why::REFUSED)) => NotJoined::Refused,
        (NotJoined::Cut, Some(why::NOT_SAVED)) => {
            NotJoined::NotSaved("the other Mac could not save it".into())
        }
        (NotJoined::Cut, Some(why::WRONG)) => NotJoined::Wrong,
        (e, _) => {
            let n = match &e {
                NotJoined::Versions(_) => code(why::VERSIONS),
                NotJoined::Wrong => code(why::WRONG),
                // The user has given up, or it took too long. The other user can have approved this Mac at that very moment, so the
                // other one has to hear that it is not joined.
                _ => goodbye(&i.lock(), &hex(id.as_bytes())),
            };
            conn.close(n, b"");
            e
        }
    })?;
    let records = Records {
        id: hex(id.as_bytes()),
        name,
        host: there.host.clone(),
        last: Some(at),
        removed: false,
        more: serde_json::Map::new(),
    };
    // Before the lock and before anything is written: it can take a while. The other Mac has this one on its list by now and does not wait
    // for ever, so what comes too late counts as a no.
    let by = Instant::now() + i.with.pace.aside;
    let ready = match timeout(i.with.pace.ready(), i.before_joining()).await {
        Ok(Ok(ready)) => ready,
        Ok(Err(why)) => {
            conn.close(goodbye(&i.lock(), &records.id), b"");
            return Err(NotJoined::NotSaved(why));
        }
        Err(_) => {
            conn.close(goodbye(&i.lock(), &records.id), b"");
            return Err(NotJoined::NotSaved(words::NOT_READY.into()));
        }
    };
    // The tools stop now, which can take most of two minutes. The link has two threads.
    let done = super::aside(|| joined(i, (no, by), &conn, records, key));
    if let (Ok(()), Some(r)) = (&done, ready) {
        r.joined();
    }
    done
}

/// Both users have said yes: this Mac takes the other one's records for its own, unless the user has given up meanwhile. Its own records
/// are counted before that and set aside after it. Not after `by`.
pub(super) fn joined(
    i: &Arc<Inner>,
    (no, by): (u64, Instant),
    conn: &Connection,
    records: Records,
    key: Key,
) -> Result<(), NotJoined> {
    let to = records.id.clone();
    let first = {
        let mut s = i.lock();
        let first = !s.is_joined();
        if let (true, true, Some(Joining::Waiting { name, number })) =
            (first && i.with.own.is_some(), s.joins == no, &s.joining)
        {
            let (name, number) = (name.clone(), number.clone());
            s.joining = Some(Joining::SettingAside { name, number });
        }
        first
    };
    let mut done = None;
    let mut write = |archive: Option<&str>| {
        let r = write_joined(i, (no, by), records.clone(), &key, archive);
        if r.is_ok() {
            // At once: the other Mac waits for it, and the rest is about this one alone.
            conn.close(code(why::DONE), b"");
        }
        done.insert(r).is_ok()
    };
    let held = match &i.with.own {
        // One that is joined already has set them aside before.
        Some(own) if first => own.set_aside(by, &mut |name| write(Some(name))),
        _ => {
            write(None);
            Ok(None)
        }
    };
    let done = match (done, &held) {
        (Some(done), _) => done,
        (None, Err(why)) => Err(NotJoined::OwnRecords(why.clone())),
        // `mac.json` says already that this Mac has joined one, and the app did not know it.
        (None, Ok(_)) => Err(NotJoined::NotSaved("mac.json was changed meanwhile".into())),
    };
    let mut s = i.lock();
    match done {
        Err(e) => {
            // Also said here, or the other Mac would keep this one on its list.
            conn.close(goodbye(&s, &to), b"");
            Err(e)
        }
        Ok(()) => {
            if let (Ok(Some(old)), true) = (held, s.is_joined()) {
                s.old = Some(old);
                i.repair(&mut s);
            }
            Ok(())
        }
    }
}

/// The step that decides. `archive` is the folder for this Mac's own records.
fn write_joined(
    i: &Arc<Inner>,
    (no, by): (u64, Instant),
    records: Records,
    key: &Key,
    archive: Option<&str>,
) -> Result<(), NotJoined> {
    let mut s = i.lock();
    let s = &mut *s;
    if s.joins != no || s.joining.is_none() {
        // Given up in the last moment. The other one takes it off its list again.
        return Err(NotJoined::Refused);
    }
    if Instant::now() > by {
        return Err(NotJoined::NotSaved(words::NOT_READY.into()));
    }
    let not_saved = |e: std::io::Error| NotJoined::NotSaved(e.to_string());
    let mut b = match s.book() {
        Some(b) => b.clone(),
        None => {
            let begun = i.on_disk(s, || keep::begin(&i.with.home, &(i.with.name)()));
            begun.map_err(not_saved)?.0
        }
    };
    if b.role == Role::Records && !b.macs.is_empty() {
        return Err(NotJoined::OwnRecords(words::KEEPS_RECORDS.into()));
    }
    b.id = hex(key.public().as_bytes());
    b.name = (i.with.name)();
    b.role = Role::Joined;
    b.records = Some(records);
    if let Some(name) = archive {
        b.set_archive(name);
    }
    i.take_role(s, b, key.clone()).map_err(not_saved)?;
    i.settle(s);
    Ok(())
}

/// For a join that ends after the other Mac has approved this one. It takes it off its list again, unless this Mac was joined to it before
/// and still is.
fn goodbye(s: &State, id: &str) -> quinn::VarInt {
    // Also while the app ends: the next start finds the old entry.
    let still = s.joined_to() == Some(id);
    code(if still { why::DONE } else { why::LEFT })
}

/// Gives the other Mac's name once both users have said yes.
async fn steps(
    i: &Arc<Inner>,
    no: u64,
    conn: &Connection,
    host: &str,
    records: Id,
    me: Id,
    same: &mut watch::Receiver<Option<bool>>,
) -> Result<String, NotJoined> {
    let line = i.with.pace.line;
    let cut = |_: Cut| NotJoined::Cut;
    let (mut to, from) = conn.open_bi().await.map_err(|_| NotJoined::Cut)?;
    let mut lines = Lines::new(from, SHORT);
    let mine = number::random();
    let first = Line::Join {
        speaks: i.speaks(),
        millryte: crate::version(),
        name: (i.with.name)(),
        commitment: hex(&number::commitment(&me, &records, &mine)),
    };
    wire::send(&mut to, &first).await.map_err(cut)?;
    let answer = timeout(line, lines.next())
        .await
        .map_err(|_| NotJoined::Cut)?;
    let Line::Meet {
        speaks,
        name,
        value,
        ..
    } = answer.map_err(cut)?
    else {
        return Err(NotJoined::Wrong);
    };
    if let Some(u) = Update::of(wire::fits(i.speaks(), speaks)) {
        return Err(NotJoined::Versions(u));
    }
    let theirs = wire::unhex(&value).ok_or(NotJoined::Wrong)?;
    wire::send(&mut to, &Line::Value(hex(&mine)))
        .await
        .map_err(cut)?;
    let name = wire::clean(&name);
    let number = number::number(&me, &records, &mine, &theirs);
    let ask = Joining::Compare {
        // What the user typed, and not what the other end calls itself: see `wire::letters`.
        name: host.into(),
        number,
    };
    if !i.joining(no, ask) {
        return Err(NotJoined::Refused);
    }
    let people = async {
        // Nothing the other end says before that counts, above all not that this Mac is approved.
        tokio::select! {
            a = same.changed() => match a.map(|()| *same.borrow()) {
                Ok(Some(true)) => {}
                _ => return Err(NotJoined::Refused),
            },
            l = lines.next() => return Err(if l.is_ok() { NotJoined::Wrong } else { NotJoined::Cut }),
        }
        wire::send(&mut to, &Line::Same).await.map_err(cut)?;
        tokio::select! {
            // The user has given up.
            _ = same.changed() => Err(NotJoined::Refused),
            l = lines.next() => match l.map_err(cut)? {
                Line::Approved => Ok(()),
                _ => Err(NotJoined::Wrong),
            },
        }
    };
    match timeout(i.with.pace.people, people).await {
        Ok(done) => done.map(|()| name),
        Err(_) => Err(NotJoined::Cut),
    }
}

/// Keeps this Mac connected until `stop`.
pub(super) async fn stay(i: Arc<Inner>, stop: Arc<Notify>) {
    let key = match &i.lock().mode {
        Mode::Known(_, k) => k.clone(),
        _ => return,
    };
    let ep = loop {
        match i.endpoint(key.clone(), None) {
            Ok(ep) => break ep,
            Err(e) => {
                crate::tell!("millryte: no link to other Macs: {e}");
                i.lock().link = LinkState::CannotReach;
            }
        }
        tokio::select! {
            () = stop.notified() => return,
            () = sleep(i.with.pace.again_at_most) => {}
        }
    };
    tokio::select! {
        () = stop.notified() => {}
        () = again_and_again(&i, &ep, &stop) => {}
    }
    // Also sends what `leave` has said.
    ep.close().await;
}

/// Whether the task that `stop` ends is still the one that keeps this Mac connected. The user may have left the other Mac, joined another
/// one, or the same one again, and then what this task has found out is about an entry that is gone.
fn current(s: &State, stop: &Arc<Notify>) -> bool {
    s.stop_link
        .as_ref()
        .is_some_and(|now| Arc::ptr_eq(now, stop))
}

async fn again_and_again(i: &Arc<Inner>, ep: &Endpoint, stop: &Arc<Notify>) {
    let pace = i.with.pace;
    let mut wait = pace.again;
    loop {
        let r = match i.lock().book().and_then(|b| b.records.clone()) {
            Some(r) => r,
            None => return,
        };
        let mut end = LinkState::Removed;
        if !r.removed {
            let was;
            (was, end) = once(i, ep, &r, stop).await;
            if was {
                wait = pace.again;
            }
        }
        {
            let mut s = i.lock();
            if !current(&s, stop) {
                return;
            }
            s.up = None;
            s.link = end;
            if end == LinkState::Removed && !r.removed {
                let kept = s.keep(i, |b| {
                    if let Some(r) = &mut b.records {
                        r.removed = true;
                    }
                });
                if let Err(e) = kept {
                    // It is asked again after the next start, and hears the same.
                    crate::tell!("millryte: that this Mac was removed is not saved: {e}");
                }
            }
        }
        if end == LinkState::Removed {
            // Only the user leads on from here. `stop` ends this.
            return std::future::pending().await;
        }
        tokio::select! {
            () = sleep(wait) => wait = (wait * 2).min(pace.again_at_most),
            // The network may need a moment, and so it begins with the short waits.
            () = i.woke.notified() => {
                ep.network_change();
                wait = pace.again;
            }
        }
    }
}

/// One connection, from finding the Mac to the end. Says whether it was connected, and what is so now.
async fn once(i: &Arc<Inner>, ep: &Endpoint, r: &Records, stop: &Arc<Notify>) -> (bool, LinkState) {
    let no = |s| (false, s);
    let Some(id) = wire::unhex(&r.id).map(Id::from_bytes) else {
        return no(LinkState::CannotReach);
    };
    let Ok(there) = i.there(&r.host) else {
        return no(LinkState::CannotReach);
    };
    let mut at = match i.find(&there).await {
        Ok(at) => at,
        Err(find::NotFound::NotAllowed) => return no(LinkState::NotAllowed),
        Err(find::NotFound::Nobody) => vec![],
    };
    // Its name may be another one now. Whoever answers there has to have its key.
    if let Some(last) = r.last.filter(|l| !at.contains(l) && in_reach(l)) {
        at.push(last);
    }
    if at.is_empty() {
        return no(LinkState::CannotReach);
    }
    let conn = match ep.connect(id, &at, wire::LINK, i.with.pace.line).await {
        Ok(c) => c,
        Err(Not::AnotherMac) => return no(LinkState::AnotherMac),
        Err(Not::Nobody | Not::NotNow) => return no(LinkState::CannotReach),
    };
    let hello = match timeout(i.with.pace.line, say_hello(i, &conn)).await {
        Ok(Ok(h)) => h,
        _ => return no(after(last_words(&conn).await)),
    };
    if let Some(u) = Update::of(wire::fits(i.speaks(), hello.speaks)) {
        conn.close(code(why::VERSIONS), b"");
        return no(LinkState::Versions(u));
    }
    {
        let mut s = i.lock();
        if !current(&s, stop) {
            return no(LinkState::Connecting);
        }
        s.up = Some(conn.clone());
        s.link = LinkState::Connected;
        let host = hello
            .host
            .filter(|h| i.there(h).is_ok() && !r.host.starts_with("localhost:"));
        let host = host.unwrap_or_else(|| r.host.clone());
        let last = reached(&conn).or(r.last);
        if (&host, last) != (&r.host, r.last) {
            let kept = s.keep(i, |b| {
                if let Some(r) = &mut b.records {
                    (r.host, r.last) = (host, last);
                }
            });
            if let Err(e) = kept {
                crate::tell!("millryte: where the other Mac is could not be saved: {e}");
            }
        }
    }
    tokio::select! {
        _ = conn.closed() => {}
        () = i.woke.notified() => {
            // The other one has given this connection up meanwhile, and here that would take a while to notice.
            conn.close(code(why::DONE), b"");
            ep.network_change();
            return (true, LinkState::Connecting);
        }
    }
    (true, after(closed(&conn)))
}

fn in_reach(a: &SocketAddr) -> bool {
    matches!(a, SocketAddr::V4(a) if find::at_home(*a.ip()))
}

fn reached(conn: &Connection) -> Option<SocketAddr> {
    Some(conn.remote_address()).filter(in_reach)
}

/// **Only the other Mac's own word that this one is not on its list leads to "removed"**, on a connection where its key was checked. After
/// that, two users would have to join the Macs again. With any other end this one stays joined and tries again.
pub(super) fn after(said: Option<u32>) -> LinkState {
    match said {
        Some(why::NOT_APPROVED | why::REMOVED) => LinkState::Removed,
        _ => LinkState::CannotReach,
    }
}

async fn say_hello(i: &Inner, conn: &Connection) -> Result<wire::Hello, Cut> {
    let (mut to, from) = conn.open_bi().await.map_err(|_| Cut)?;
    wire::send(&mut to, &Line::Hello(i.hello(None))).await?;
    let _ = to.finish();
    match Lines::new(from, wire::HELLO).next().await? {
        Line::Hello(h) => Ok(h),
        _ => Err(Cut),
    }
}
