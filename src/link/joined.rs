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
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::{watch, Notify};
use tokio::time::{sleep, timeout};

/// The other Mac as the user entered it.
#[derive(Debug, Clone)]
struct There {
    host: String,
    port: u16,
}

/// Ends a search when nobody waits for it any more.
struct Over(Arc<AtomicBool>);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
    }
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
        let limit = self.with.pace.look;
        let over = Over(Arc::default());
        let is_over = over.0.clone();
        let look = tokio::task::spawn_blocking(move || find::look(&host, limit, near, &is_over));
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
        let mut s = i.lock();
        let s = &mut *s;
        let busy = matches!(&s.joining, Some(j) if !matches!(j, Joining::Failed { .. }));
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
            still: false,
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
            Some(Joining::Waiting { number, .. }) if number == compared && !yes => {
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

    /// Back to normal mode, with this Mac's own records. The other Mac is told if it can be reached.
    pub fn leave(&self) -> Result<(), String> {
        let i = &self.0;
        let mut s = i.lock();
        let s = &mut *s;
        if s.role() != Role::Joined {
            return Ok(());
        }
        let more = s.book().map(|b| b.more.clone()).unwrap_or_default();
        // The same key as before, unless that one is gone.
        let begun = i.on_disk(s, || keep::begin(&i.with.home, &(i.with.name)()));
        let (mut b, k) = begun.map_err(|e| e.to_string())?;
        b.more = more;
        i.take_role(s, b, k).map_err(|e| e.to_string())?;
        i.settle(s);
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

/// Looks for the other Mac, and goes on for a while when nobody answers. **macOS does not say that it is still asking the user about the
/// local network**: until the answer is there, it looks as if the name were wrong. After a yes, the next look finds the Mac.
async fn look_on<F>(
    i: &Inner,
    no: u64,
    host: &str,
    look: impl Fn() -> F,
) -> Result<Vec<SocketAddr>, NotJoined>
where
    F: std::future::Future<Output = Result<Vec<SocketAddr>, find::NotFound>>,
{
    let pace = i.with.pace;
    let until = tokio::time::Instant::now() + pace.look_on;
    loop {
        let next = tokio::time::Instant::now() + pace.look;
        match look().await {
            Ok(at) => return Ok(at),
            Err(find::NotFound::NotAllowed) => return Err(NotJoined::NotAllowed),
            Err(find::NotFound::Nobody) => {}
        }
        // One that comes back at once is not asked again at once.
        tokio::time::sleep_until(next.min(until)).await;
        if tokio::time::Instant::now() >= until {
            return Err(NotJoined::Nobody);
        }
        let still = Joining::Looking {
            host: host.into(),
            still: true,
        };
        if !i.joining(no, still) {
            return Err(NotJoined::Refused);
        }
    }
}

async fn join(
    i: &Arc<Inner>,
    no: u64,
    there: There,
    key: Key,
    mut same: watch::Receiver<Option<bool>>,
) -> Result<(), NotJoined> {
    let search = look_on(i, no, &there.host, || i.find(&there));
    let at = tokio::select! {
        at = search => at?,
        // The user has given up. Nothing is sent on this before there is a number.
        _ = same.changed() => return Err(NotJoined::Refused),
    };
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
    let by = Instant::now() + i.with.pace.ready();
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
    let done = joined(i, (no, by), &conn, records, key);
    if let (Ok(()), Some(r)) = (&done, ready) {
        r.joined();
    }
    done
}

/// Both users have said yes: this Mac takes the other one's records for its own, unless the user has given up meanwhile. Not after `by`.
pub(super) fn joined(
    i: &Arc<Inner>,
    (no, by): (u64, Instant),
    conn: &Connection,
    records: Records,
    key: Key,
) -> Result<(), NotJoined> {
    {
        let mut s = i.lock();
        let s = &mut *s;
        if s.joins != no || s.joining.is_none() {
            // Given up in the last moment. The other one takes it off its list again.
            conn.close(goodbye(s, &records.id), b"");
            return Err(NotJoined::Refused);
        }
        if Instant::now() > by {
            conn.close(goodbye(s, &records.id), b"");
            return Err(NotJoined::NotSaved(words::NOT_READY.into()));
        }
        let with = records.id.clone();
        // Also said here, or the other Mac would keep this one on its list.
        let not_saved = |s: &State, e: std::io::Error| {
            conn.close(goodbye(s, &with), b"");
            NotJoined::NotSaved(e.to_string())
        };
        let mut b = match s.book() {
            Some(b) => b.clone(),
            None => {
                let begun = i.on_disk(s, || keep::begin(&i.with.home, &(i.with.name)()));
                begun.map_err(|e| not_saved(s, e))?.0
            }
        };
        b.id = hex(key.public().as_bytes());
        b.name = (i.with.name)();
        b.role = Role::Joined;
        b.macs.clear();
        b.records = Some(records);
        i.take_role(s, b, key).map_err(|e| not_saved(s, e))?;
        i.settle(s);
    }
    conn.close(code(why::DONE), b"");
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

#[cfg(test)]
mod tests {
    use super::super::{Pace, With};
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const HOST: &str = "studio.local";

    /// A search with the real waits, on a clock that jumps. `answer` gets the seconds since it began. Gives what came of it, after how many
    /// seconds and looks, and what the menu said last. `silent`: a look that finds nothing takes its whole time, as with macOS. Otherwise it
    /// comes back at once.
    fn search(
        silent: bool,
        answer: impl Fn(u64) -> Result<Vec<SocketAddr>, find::NotFound>,
    ) -> (
        Result<Vec<SocketAddr>, NotJoined>,
        u64,
        usize,
        Option<Joining>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let link = Link::start(With {
            home: dir.path().into(),
            real: false,
            port: 0,
            pace: Pace::default(),
            near: |_| false,
            name: Box::new(|| "Mac".into()),
            tools: Box::new(Default::default),
            calls: None,
            still: Box::new(|write| {
                write();
                Ok(())
            }),
        });
        link.0.lock().joining = Some(Joining::Looking {
            host: HOST.into(),
            still: false,
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let looks = AtomicUsize::new(0);
        let (end, after) = rt.block_on(async {
            let began = tokio::time::Instant::now();
            let look = || async {
                assert!(looks.fetch_add(1, SeqCst) < 100, "it does not wait");
                let r = answer(began.elapsed().as_secs());
                if silent && r == Err(find::NotFound::Nobody) {
                    sleep(link.0.with.pace.look).await;
                }
                r
            };
            let end = look_on(&link.0, 0, HOST, look).await;
            (end, began.elapsed().as_secs())
        });
        let says = link.0.lock().joining.clone();
        (end, after, looks.load(SeqCst), says)
    }

    #[test]
    fn a_yes_to_macos_leads_on_and_a_no_is_said_however_late_it_comes() {
        let at: SocketAddr = "192.168.1.20:47341".parse().unwrap();
        let still = Some(Joining::Looking {
            host: HOST.into(),
            still: true,
        });
        for (answered, found) in [(3, 5), (5, 5), (40, 40), (113, 115)] {
            let r = search(true, |s| match s >= answered {
                true => Ok(vec![at]),
                false => Err(find::NotFound::Nobody),
            });
            assert_eq!((r.0, r.1), (Ok(vec![at]), found), "yes after {answered}");
            assert_eq!(r.3, still, "yes after {answered}");
            let r = search(true, |s| match s >= answered {
                true => Err(find::NotFound::NotAllowed),
                false => Err(find::NotFound::Nobody),
            });
            assert_eq!((r.0, r.1), (Err(NotJoined::NotAllowed), found));
        }
    }

    #[test]
    fn a_name_that_nobody_has_is_given_up_after_two_minutes() {
        for silent in [true, false] {
            let (end, after, looks, _) = search(silent, |_| Err(find::NotFound::Nobody));
            assert_eq!((end, after, looks), (Err(NotJoined::Nobody), 120, 24));
        }
        let says = words::joining(&Joining::Failed {
            host: HOST.into(),
            why: NotJoined::Nobody,
        });
        // It cannot know which of the two it was.
        for part in ["Check the name", "macOS may not let", words::ALLOW] {
            assert!(says.1.contains(part), "{part}: {}", says.1);
        }
    }
}
