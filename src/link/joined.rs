//! The Mac that joins another one, and then stays connected to it.

use super::keep::{Records, Role};
use super::moves::{Kind, Peer};
use super::net::{closed, last_words, Endpoint, Id, Key, Not};
use super::wire::{self, code, hex, why, Cut, Line, Lines, SHORT};
use super::{
    aside, find, keep, number, words, Answered, Inner, Joining, Link, LinkState, Mode, NotJoined,
    State, Update,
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
        let at = look.await.unwrap_or(Err(find::NotFound::Nobody(0)))?;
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
        let first = {
            let s = i.lock();
            if let Some(why) = s.in_the_way() {
                return Err(why.into());
            }
            !s.is_joined()
        };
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
            so_far: None,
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
            may_leave(&s)?;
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
        let mut s = i.lock();
        s.leaving = false;
        let left = held.and(done);
        if let (Err(why), true) = (&left, s.is_joined()) {
            let now = i.with.own.as_ref().and_then(|o| o.now());
            if now.is_some_and(|(_, done)| !done) {
                i.repair(&mut s);
                s.old.get_or_insert_default().not_left = Some(why.clone());
            }
        }
        left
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
        // Again, in the same step as the write: a move can have begun since the click.
        may_leave(s)?;
        let more = s.book().map(|b| (b.id.clone(), b.more.clone()));
        let (was, more) = more.unwrap_or_default();
        // The same key as before, unless that one is gone.
        let begun = self.on_disk(s, || keep::begin(&self.with.home, &(self.with.name)()));
        let (mut b, k) = begun.map_err(|e| e.to_string())?;
        // Its line stays only if this is still the same Mac.
        let id = std::mem::replace(&mut b.id, was);
        b.more = more;
        b.has_id(id);
        b.no_archive();
        self.take_role(s, b, k).map_err(|e| e.to_string())?;
        s.old = None;
        self.settle(s);
        Ok(())
    }
}

/// Not while the records move, and not after they have moved away: then those here are old. The mark in their folder says the same, also when no
/// line counts any more, and is looked at by `old_records`.
fn may_leave(s: &State) -> Result<(), String> {
    if let Some(why) = s.in_the_way() {
        return Err(why.into());
    }
    match s.moves.has_given() {
        Some(to) => Err(words::records_have_moved(&wire::letters(&to.name))),
        None => Ok(()),
    }
}

/// For the log: what came of each step while a Mac joins, and when. Never a name or an address.
fn note(began: Instant, what: std::fmt::Arguments) {
    let now = crate::tool::clock();
    let after = began.elapsed().as_secs_f32();
    crate::tell!("millryte: joining, {now}, after {after:.1} s: {what}");
}

/// The other Mac's key, from itself. Not to be trusted before two people have compared the number.
async fn greeting(at: &[SocketAddr], began: Instant) -> Result<(Id, SocketAddr), NotJoined> {
    let mut why = NotJoined::NoAnswer;
    for a in at {
        let mut there = false;
        let ask = async {
            let mut c = tokio::net::TcpStream::connect(a).await?;
            there = true;
            let mut text = vec![];
            (&mut c).take(200).read_to_end(&mut text).await?;
            std::io::Result::Ok(text)
        };
        let said = timeout(Duration::from_secs(3), ask).await;
        match &said {
            Ok(Ok(text)) => note(began, format_args!("connection: {} bytes", text.len())),
            Ok(Err(e)) => note(
                began,
                format_args!("connection: macOS error {}", e.raw_os_error().unwrap_or(0)),
            ),
            Err(_) => note(
                began,
                format_args!("connection: no answer in 3 s, connected: {there}"),
            ),
        }
        match said {
            Ok(Ok(text)) if !text.is_empty() => {
                let id = wire::greeting(&text).and_then(|g| wire::unhex(&g.millryte));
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

/// Finds the other Mac and gets its key. While it is not there, it tries again for a while, **because macOS may still be asking the user
/// about the local network**. Until the answer, macOS says nothing, or says no before the user has, and it can do so to the search and to the
/// connection. After a yes, the next try gets through.
async fn reach<F, G>(
    i: &Inner,
    no: u64,
    host: &str,
    find: impl Fn() -> F,
    greet: impl Fn(Vec<SocketAddr>) -> G,
) -> Result<(Id, SocketAddr), NotJoined>
where
    F: std::future::Future<Output = Result<Vec<SocketAddr>, find::NotFound>>,
    G: std::future::Future<Output = Result<(Id, SocketAddr), NotJoined>>,
{
    let once = || async {
        let at = find().await.map_err(|e| match e {
            find::NotFound::NotAllowed => NotJoined::NotAllowed,
            find::NotFound::Nobody(_) => NotJoined::Nobody,
        })?;
        for _ in 0..16 {
            match greet(at.clone()).await {
                // The other user may have clicked just now, and its port takes a moment.
                Err(NotJoined::NotLetting) => sleep(Duration::from_millis(500)).await,
                other => return other,
            }
        }
        greet(at).await
    };
    let pace = i.with.pace;
    let until = tokio::time::Instant::now() + pace.look_on;
    loop {
        let next = tokio::time::Instant::now() + pace.look;
        let why = match once().await {
            Err(e @ (NotJoined::Nobody | NotJoined::NoAnswer | NotJoined::NotAllowed)) => e,
            other => return other,
        };
        let looking = Joining::Looking {
            host: host.into(),
            so_far: Some(why.clone()),
        };
        if !i.joining(no, looking) {
            return Err(NotJoined::Refused);
        }
        // One that comes back at once is not asked again at once.
        tokio::time::sleep_until(next.min(until)).await;
        if tokio::time::Instant::now() >= until {
            return Err(why);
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
    let began = Instant::now();
    let search = reach(
        i,
        no,
        &there.host,
        || async {
            let r = i.find(&there).await;
            match &r {
                Ok(at) => note(began, format_args!("search: {} addresses", at.len())),
                Err(find::NotFound::NotAllowed) => {
                    note(began, format_args!("search: macOS does not allow it"));
                }
                Err(find::NotFound::Nobody(e)) => {
                    note(
                        began,
                        format_args!("search: nothing found, macOS error {e}"),
                    );
                }
            }
            r
        },
        |at| async move { greeting(&at, began).await },
    );
    let (id, at) = tokio::select! {
        found = search => found?,
        // The user has given up. Nothing is sent on this before there is a number.
        _ = same.changed() => return Err(NotJoined::Refused),
    };
    if id == key.public() {
        return Err(NotJoined::Itself);
    }
    let ep = i.endpoint(key.clone(), None).map_err(|e| {
        crate::tell!("millryte: no link to other Macs: {e}");
        NotJoined::Cut
    })?;
    let done = with(i, (no, began), &ep, (id, at), &there, key, same).await;
    ep.close().await;
    done
}

async fn with(
    i: &Arc<Inner>,
    (no, began): (u64, Instant),
    ep: &Endpoint,
    (id, at): (Id, SocketAddr),
    there: &There,
    key: Key,
    mut same: watch::Receiver<Option<bool>>,
) -> Result<(), NotJoined> {
    let line = i.with.pace.line;
    let conn = ep.connect(id, &[at], wire::JOIN, line).await;
    match &conn {
        Ok(_) => note(began, format_args!("link: made")),
        Err(e) => note(began, format_args!("link: none, {e:?}")),
    }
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
        // One that is joined already has set them aside before. Its tools are down, and hear of the new Mac from `Calls::role_changed`.
        Some(own) if first => own.set_aside(by, &|| true, &mut |name| write(Some(name))),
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
pub(super) fn write_joined(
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
    // A move can have begun since the click.
    if let Some(why) = s.in_the_way() {
        return Err(NotJoined::NotSaved(why.into()));
    }
    if Instant::now() > by {
        // Nobody waits for calls any more by now. What has taken the time is the counting, if there was any.
        return Err(match archive {
            Some(_) => NotJoined::OwnRecords(words::TOO_LONG.into()),
            None => NotJoined::NotSaved(words::NOT_READY.into()),
        });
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
    b.has_id(hex(key.public().as_bytes()));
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

/// The socket from which this Mac connects. `None`: it was stopped meanwhile. `cannot` runs after each try that failed.
async fn socket(i: &Arc<Inner>, stop: &Notify, cannot: impl Fn()) -> Option<Endpoint> {
    let key = match &i.lock().mode {
        Mode::Known(_, k) => k.clone(),
        _ => return None,
    };
    loop {
        match i.endpoint(key.clone(), None) {
            Ok(ep) => return Some(ep),
            Err(e) => {
                crate::tell!("millryte: no link to other Macs: {e}");
                cannot();
            }
        }
        tokio::select! {
            () = stop.notified() => return None,
            () = sleep(i.with.pace.again_at_most) => {}
        }
    }
}

/// Keeps this Mac connected until `stop`.
pub(super) async fn stay(i: Arc<Inner>, stop: Arc<Notify>) {
    let cannot = || i.lock().link = LinkState::CannotReach;
    let Some(ep) = socket(&i, &stop, cannot).await else {
        return;
    };
    tokio::select! {
        () = stop.notified() => {}
        () = again_and_again(&i, &ep, &stop) => {}
    }
    // Also sends what `leave` has said.
    ep.close().await;
}

/// Connects to a Mac that has to hear how a move ended, again and again until `stop`. **Nothing but that is said on this connection.**
pub(super) async fn tell(i: Arc<Inner>, to: Peer, stop: Arc<Notify>) {
    let Some(ep) = socket(&i, &stop, || {}).await else {
        return;
    };
    tokio::select! {
        () = stop.notified() => {}
        () = tell_again_and_again(&i, &ep, &to, &stop) => {}
    }
    ep.close().await;
}

async fn tell_again_and_again(i: &Arc<Inner>, ep: &Endpoint, to: &Peer, stop: &Arc<Notify>) {
    let pace = i.with.pace;
    let mut wait = pace.again;
    // False if another task tells that Mac now, or none does.
    let is_now = |now: Option<(Connection, String)>| {
        let mut s = i.lock();
        let t = s.tells.get_mut(&to.id);
        let mine = t.filter(|t| Arc::ptr_eq(&t.stop, stop));
        mine.map(|t| t.conn = now).is_some()
    };
    loop {
        let end = match connect(i, ep, (&to.id, &to.host, None), true).await {
            Err(end) => end,
            Ok((conn, hello)) => {
                wait = pace.again;
                if !is_now(Some((conn.clone(), hello.millryte.clone()))) {
                    return;
                }
                super::streams::back::answer(i, (&to.id, &hello.millryte), true, &conn);
                tokio::select! {
                    _ = conn.closed() => {}
                    () = i.woke.notified() => {
                        conn.close(code(why::DONE), b"");
                        ep.network_change();
                    }
                }
                if !is_now(None) {
                    return;
                }
                after(closed(&conn))
            }
        };
        if end == LinkState::Removed {
            aside(|| i.not_approved(&to.id));
        }
        tokio::select! {
            () = sleep(wait) => wait = (wait * 2).min(pace.again_at_most),
            () = i.woke.notified() => {
                ep.network_change();
                wait = pace.again;
            }
        }
    }
}

/// Whether the Mac with this key can be reached under this name, before `end`. **Nothing is said to it.** It tries until then, because macOS may
/// be asking the user here or there. Not on a thread of the link: it waits.
pub(super) fn reaches(i: &Arc<Inner>, mac: &str, host: &str, end: Instant) -> bool {
    let Some(r) = i.runtime.get() else {
        return false;
    };
    let quits = async {
        while !i.quits.load(SeqCst) {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let tries = async {
        let Some(ep) = socket(i, &Notify::new(), || {}).await else {
            return false;
        };
        let found = tokio::select! {
            () = quits => false,
            found = tokio::time::timeout_at(end.into(), try_to_reach(i, &ep, mac, host)) => {
                found.unwrap_or(false)
            }
        };
        ep.close().await;
        found
    };
    // Counted like every other task with a socket, so that the end of the app waits for it.
    i.running.fetch_add(1, SeqCst);
    let found = r.block_on(tries);
    i.running.fetch_sub(1, SeqCst);
    found
}

async fn try_to_reach(i: &Arc<Inner>, ep: &Endpoint, mac: &str, host: &str) -> bool {
    let id = wire::unhex(mac).map(Id::from_bytes);
    let (Some(id), Ok(there)) = (id, i.there(host)) else {
        return false;
    };
    loop {
        if let Ok(at) = i.find(&there).await {
            if let Ok(conn) = ep.connect(id, &at, wire::LINK, i.with.pace.line).await {
                conn.close(code(why::DONE), b"");
                return true;
            }
        }
        sleep(i.with.pace.again).await;
    }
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
        let (r, given) = {
            let s = i.lock();
            let given = s.moves.last().is_some_and(|l| l.kind == Kind::Given);
            match s.book().and_then(|b| b.records.clone()) {
                Some(r) => (r, given),
                None => return,
            }
        };
        let mut end = LinkState::Removed;
        let mut said_no = false;
        if !r.removed || given {
            let was;
            (was, end) = once(i, ep, &r, stop).await;
            if was {
                wait = pace.again;
            }
            said_no = end == LinkState::Removed;
        }
        // The other Mac has to hear that the records are its own, and this one that it has them. If the asking ended here, nobody would.
        if given && end == LinkState::Removed {
            end = LinkState::CannotReach;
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
        if said_no {
            aside(|| i.not_approved(&r.id));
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

/// From finding the Mac with this id to its hello. It is looked for under this name, and at the last address where it was. An error is what is so
/// now. `only_moves`: see `Inner::hello`.
async fn connect(
    i: &Arc<Inner>,
    ep: &Endpoint,
    (id, host, last): (&str, &str, Option<SocketAddr>),
    only_moves: bool,
) -> Result<(Connection, wire::Hello), LinkState> {
    let id = wire::unhex(id).map(Id::from_bytes);
    let id = id.ok_or(LinkState::CannotReach)?;
    let there = i.there(host).map_err(|_| LinkState::CannotReach)?;
    let mut at = match i.find(&there).await {
        Ok(at) => at,
        Err(find::NotFound::NotAllowed) => return Err(LinkState::NotAllowed),
        Err(find::NotFound::Nobody(_)) => vec![],
    };
    // Its name may be another one now. Whoever answers there has to have its key.
    if let Some(last) = last.filter(|l| !at.contains(l) && in_reach(l)) {
        at.push(last);
    }
    if at.is_empty() {
        return Err(LinkState::CannotReach);
    }
    let conn = match ep.connect(id, &at, wire::LINK, i.with.pace.line).await {
        Ok(c) => c,
        Err(Not::AnotherMac) => return Err(LinkState::AnotherMac),
        Err(Not::Nobody | Not::NotNow) => return Err(LinkState::CannotReach),
    };
    let hello = match timeout(i.with.pace.line, say_hello(i, &conn, only_moves)).await {
        Ok(Ok(h)) => h,
        _ => return Err(after(last_words(&conn).await)),
    };
    if let Some(u) = Update::of(wire::fits(i.speaks(), hello.speaks)) {
        conn.close(code(why::VERSIONS), b"");
        return Err(LinkState::Versions(u));
    }
    Ok((conn, hello))
}

/// One connection, from finding the Mac to the end. Says whether it was connected, and what is so now.
async fn once(i: &Arc<Inner>, ep: &Endpoint, r: &Records, stop: &Arc<Notify>) -> (bool, LinkState) {
    let (conn, hello) = match connect(i, ep, (&r.id, &r.host, r.last), false).await {
        Ok(both) => both,
        Err(end) => return (false, end),
    };
    {
        let mut s = i.lock();
        if !current(&s, stop) {
            return (false, LinkState::Connecting);
        }
        s.up = Some(conn.clone());
        s.up_millryte.clone_from(&hello.millryte);
        s.link = LinkState::Connected;
        let host = hello
            .host
            .filter(|h| i.there(h).is_ok() && !r.host.starts_with("localhost:"));
        let host = host.unwrap_or_else(|| r.host.clone());
        let last = reached(&conn).or(r.last);
        // It can have been removed there and be on the list again: one that has given its records away goes on asking.
        if (&host, last, false) != (&r.host, r.last, r.removed) {
            let kept = s.keep(i, |b| {
                if let Some(r) = &mut b.records {
                    (r.host, r.last, r.removed) = (host, last, false);
                }
            });
            if let Err(e) = kept {
                crate::tell!("millryte: where the other Mac is could not be saved: {e}");
            }
        }
    }
    super::streams::back::answer(i, (&r.id, &hello.millryte), false, &conn);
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

async fn say_hello(i: &Inner, conn: &Connection, only_moves: bool) -> Result<wire::Hello, Cut> {
    let (mut to, from) = conn.open_bi().await.map_err(|_| Cut)?;
    wire::send(&mut to, &Line::Hello(i.hello(None, only_moves))).await?;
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

    /// What the stand-in for macOS and the other Mac does with one step.
    #[derive(Clone, Copy, PartialEq)]
    enum Does {
        Works,
        Silent,
        /// At once.
        No,
    }
    use Does::{No, Silent, Works};

    /// A join up to the other Mac's key, with the real waits, on a clock that jumps. `does` gets the seconds since it began, and says what
    /// the search and the connection do then. Gives what came of it, after how many seconds and searches, and each reason in the menu.
    fn reached(
        does: impl Fn(u64) -> (Does, Does),
    ) -> (Result<(), NotJoined>, u64, usize, Vec<NotJoined>) {
        let dir = tempfile::tempdir().unwrap();
        let link = Link::start(With {
            moving: None,
            own: None,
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
            so_far: None,
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let looks = AtomicUsize::new(0);
        let said = std::cell::RefCell::new(vec![]);
        let hear = || {
            if let Some(Joining::Looking {
                so_far: Some(w), ..
            }) = &link.0.lock().joining
            {
                if said.borrow().last() != Some(w) {
                    said.borrow_mut().push(w.clone());
                }
            }
        };
        let at: SocketAddr = "192.168.1.20:47341".parse().unwrap();
        let key = Key::generate().public();
        let (end, after) = rt.block_on(async {
            let began = tokio::time::Instant::now();
            let now = || does(began.elapsed().as_secs());
            let find = || async {
                assert!(looks.fetch_add(1, SeqCst) < 100, "it does not wait");
                hear();
                match now().0 {
                    Works => return Ok(vec![at]),
                    Silent => sleep(link.0.with.pace.look).await,
                    No => return Err(find::NotFound::NotAllowed),
                }
                Err(find::NotFound::Nobody(0))
            };
            let greet = |to: Vec<SocketAddr>| async move {
                assert_eq!(to, [at]);
                match now().1 {
                    Works => return Ok((key, at)),
                    Silent => sleep(Duration::from_secs(3)).await,
                    No => {}
                }
                Err(NotJoined::NoAnswer)
            };
            let end = reach(&link.0, 0, HOST, find, greet).await;
            (end.map(|_| ()), began.elapsed().as_secs())
        });
        hear();
        (end, after, looks.load(SeqCst), said.into_inner())
    }

    /// Before the user has answered, macOS can hold back the search or the connection, and can say so or not.
    #[test]
    fn a_yes_to_macos_leads_on_however_late_and_wherever_it_stood_in_the_way() {
        for (before, why) in [
            ((Silent, Silent), NotJoined::Nobody),
            ((No, No), NotJoined::NotAllowed),
            ((Works, Silent), NotJoined::NoAnswer),
            ((Works, No), NotJoined::NoAnswer),
        ] {
            for (yes, found) in [(3, 5), (5, 5), (40, 40), (113, 115)] {
                let r = reached(|s| if s >= yes { (Works, Works) } else { before });
                let (end, after, _, said) = r;
                assert_eq!((end, after), (Ok(()), found), "{why:?}, yes after {yes}");
                assert_eq!(said, std::slice::from_ref(&why), "yes after {yes}");
            }
            let r = reached(|_| before);
            assert_eq!((r.0, r.1, r.2), (Err(why.clone()), 120, 24));
        }
    }

    /// macOS first says nothing, and the user then says no.
    #[test]
    fn a_no_to_macos_is_said_at_once_and_a_later_yes_still_counts() {
        let (end, after, _, said) = reached(|s| match s {
            0..20 => (Silent, Silent),
            20..60 => (No, No),
            _ => (Works, Works),
        });
        assert_eq!((end, after), (Ok(()), 60));
        assert_eq!(said, [NotJoined::Nobody, NotJoined::NotAllowed]);
    }

    /// The user can have allowed it since, and the name be wrong. So the last word is the one that names both reasons.
    #[test]
    fn a_no_and_then_silence_does_not_claim_that_macos_still_says_no() {
        let (end, after, _, said) = reached(|s| match s {
            0..20 => (No, No),
            _ => (Silent, Silent),
        });
        assert_eq!((end, after), (Err(NotJoined::Nobody), 120));
        assert_eq!(said, [NotJoined::NotAllowed, NotJoined::Nobody]);
        let why = NotJoined::Nobody;
        let (_, text) = words::joining(&Joining::Failed {
            host: HOST.into(),
            why,
        });
        assert!(
            text.contains("Check the name") && text.contains(words::ALLOW),
            "{text}"
        );
    }
}
