//! The Mac with the records: listening, letting a Mac in, and removing it.

use super::keep::{Mac, Role};
use super::net::Lets;
use super::places::{Place, Places};
use super::wire::{self, code, hex, why, Cut, Fit, Greeting, Line, Lines, SHORT};
use super::{
    aside, find, keep, net, now, number, streams, words, Answered, Ask, Asking, Inner, Link, Mode,
    Open, State, Update, Window,
};
use super::{ATTEMPTS, AT_ONCE};
use quinn::{Connection, Incoming};
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::{watch, Notify};
use tokio::time::{sleep, timeout};

/// Connections that nobody has approved yet, at the same time.
const STRANGERS: usize = 64;
/// And of them from one address, so that one device cannot take the places of all others.
const FROM_ONE: usize = 16;

/// What the first approval may take: see `Patience`. The question does not run out before that.
const FIRST: Duration = Duration::from_secs(60);

/// How often it tries to listen before that counts as a problem. Together less than the other Mac waits for an answer.
const QUICK: u32 = 20;

impl State {
    /// No more of it, and whoever is asking goes away.
    pub(super) fn stop_letting(&mut self) {
        self.lettings += 1;
        self.window = None;
        self.asking.clear();
    }
}

impl Link {
    /// The user lets another Mac join, for some minutes.
    pub fn let_join(&self) {
        let i = &self.0;
        let mut s = i.lock();
        let s = &mut *s;
        if s.role() != Role::Records || s.is_moving() || s.joining.is_some() || i.quits.load(SeqCst)
        {
            return;
        }
        s.put_away();
        i.called(s);
        if matches!(s.mode, Mode::Normal) {
            match i.on_disk(s, || keep::begin(&i.with.home, &(i.with.name)())) {
                Ok((b, k)) => s.mode = Mode::Known(Box::new(b), k),
                Err(e) => s.wrong = Some(words::not_begun(&e.to_string())),
            }
        }
        if !matches!(s.mode, Mode::Known(..)) {
            return;
        }
        s.lettings += 1;
        s.window = Some(Window {
            until: now() + i.with.pace.window,
            attempts: ATTEMPTS,
            refused: BTreeSet::new(),
        });
        i.settle(s);
    }

    pub fn stop_letting(&self) {
        let mut s = self.0.lock();
        s.stop_letting();
        self.0.settle(&mut s);
    }

    /// The user's answer to one question. The ticket is from the question that was on the screen, so a click that comes late answers
    /// no other one.
    pub fn answer(&self, ticket: u64, yes: bool) -> Answered {
        let mut s = self.0.lock();
        let s = &mut *s;
        let Some(n) = s.asking.iter().position(|a| a.shown.ticket == ticket) else {
            // The other user can have said yes just before this one said no.
            let id = s.approved_by.iter().find(|(t, _)| *t == ticket);
            let on = id.zip(s.book());
            let mac = on.and_then(|((_, id), b)| b.macs.iter().find(|m| m.id == *id));
            return mac.map_or(Answered::Over, |m| {
                Answered::Already(wire::letters(&m.name))
            });
        };
        let _ = s.asking[n].answer.send(Some(yes));
        if yes {
            s.asking[n].shown.waits_for_other = true;
        } else {
            let a = s.asking.remove(n);
            if let Some(w) = &mut s.window {
                w.refused.insert(a.id);
            }
            self.0.settle(s);
        }
        Answered::InTime
    }

    /// Takes a Mac off the list and ends its connection, as one step. It is cut off also if that cannot be saved: then the app goes on
    /// trying to, and says so.
    pub fn remove(&self, id: &str) {
        let i = &self.0;
        // A call that is being noted comes before this, and `Answers::removed` finds it there.
        let _noting = aside(|| i.noting.write().unwrap());
        let mut s = i.lock();
        let s = &mut *s;
        let Mode::Known(b, _) = &mut s.mode else {
            return;
        };
        let Some(gone) = b.macs.iter().find(|m| m.id == id).cloned() else {
            return;
        };
        // Every entry of it, should the file have it twice.
        b.macs.retain(|m| m.id != id);
        if let Some(o) = s.open.remove(id) {
            o.conn.close(code(why::REMOVED), b"removed");
        }
        s.asking.retain(|a| a.id != id);
        s.save_or_warn(
            i,
            id,
            "removing a Mac",
            words::removed_not_saved(&gone.name),
        );
        i.news(streams::News::Removed(gone.id));
        i.settle(s);
    }

    /// The user lets an approved Mac sign off, or no longer. **Only a click in the menu leads here**: no command, no request and no page.
    /// `approval` is that of the entry which was on the screen. False if it is not on the list any more, and then nothing has changed.
    ///
    /// Off counts at once, also if that cannot be saved: then the app goes on trying to, and says so. On counts only once it is saved.
    /// As with `remove`, this falls between two changes on a page and never into the last look at one. One that the tool has already runs
    /// to its end.
    pub fn set_sign_off(&self, id: &str, approval: u64, may: bool) -> bool {
        let i = &self.0;
        let _noting = aside(|| i.noting.write().unwrap());
        let mut s = i.lock();
        let s = &mut *s;
        if !s.approved(id) || s.approval(id) != approval {
            return false;
        }
        s.put_away();
        let name = s.book().and_then(|b| b.macs.iter().find(|m| m.id == id));
        let name = name.map_or(String::new(), |m| m.name.clone());
        // Every entry of it, should the file have it twice.
        let set = |b: &mut keep::Book| {
            let its = b.macs.iter_mut().filter(|m| m.id == id);
            its.for_each(|m| m.sign_off = may);
        };
        if may {
            match s.keep_or_find(i, set) {
                Ok(()) => s.no_warning(id),
                Err(e) => s.wrong = Some(words::may_not_yet(&name, &e.to_string())),
            }
        } else if let Mode::Known(b, _) = &mut s.mode {
            set(b);
            s.save_or_warn(
                i,
                id,
                "that a Mac may not sign off",
                words::may_not_unsaved(&name),
            );
        }
        true
    }
}

/// Until `stop`. A port that is taken is tried again.
pub(super) async fn listen(i: Arc<Inner>, stop: Arc<Notify>) {
    let mut tries = 0;
    let ep = loop {
        let key = match &i.lock().mode {
            Mode::Known(_, k) => k.clone(),
            _ => return,
        };
        match i.endpoint(key, Some(i.with.port)) {
            Ok(ep) => break ep,
            Err(e) => {
                tries += 1;
                // One that has just been closed may need a moment.
                if tries == QUICK {
                    crate::tell!("millryte: no link to other Macs, port {}: {e}", i.with.port);
                    i.lock().port_wrong = Some(words::port_taken(i.with.port));
                }
            }
        }
        let wait = Duration::from_millis(if tries < QUICK { 200 } else { 5000 });
        tokio::select! {
            () = stop.notified() => return,
            () = sleep(wait) => {}
        }
    };
    {
        let mut s = i.lock();
        s.port_wrong = None;
        // Not for one that was told to stop meanwhile.
        if s.stop_listening
            .as_ref()
            .is_some_and(|now| Arc::ptr_eq(now, &stop))
        {
            s.hears.send_replace(true);
        }
    }
    let strangers = Places::new(STRANGERS, FROM_ONE);
    loop {
        tokio::select! {
            () = stop.notified() => break,
            c = ep.accept() => match c {
                Some(c) => take(&i, &strangers, c),
                None => break,
            }
        }
    }
    // Says goodbye to those that are still there.
    ep.close().await;
}

fn take(i: &Arc<Inner>, strangers: &Arc<Places<Ipv4Addr>>, c: Incoming) {
    let from = match c.remote_address() {
        SocketAddr::V4(a) if (i.with.near)(*a.ip()) => Some(*a.ip()),
        _ => None,
    };
    let Some(from) = from else {
        return c.ignore();
    };
    // Each has to show first that it is where it says. Until then it takes no place, none of somebody else's either, and gets no more than
    // it has sent.
    if !c.remote_address_validated() {
        let _ = c.retry();
        return;
    }
    let Some(place) = strangers.place(from) else {
        return c.refuse();
    };
    let i = i.clone();
    tokio::spawn(async move {
        let Ok(c) = c.accept() else { return };
        let Ok(Ok(conn)) = timeout(i.with.pace.line, c).await else {
            return;
        };
        if net::protocol(&conn).as_deref() == Some(wire::LINK) {
            link(&i, conn, place).await;
        } else {
            let n = match asked(&i, &conn).await {
                Ok(()) => why::DONE,
                Err(n) => n,
            };
            conn.close(code(n), b"");
        }
    });
}

/// Gives this Mac's key to whoever asks, while it lets one join: see `Greeting`. Reads nothing.
pub(super) async fn greet(i: Arc<Inner>, stop: Arc<Notify>) {
    let id = match &i.lock().mode {
        Mode::Known(b, _) => b.id.clone(),
        _ => return,
    };
    let text = serde_json::to_string(&Greeting { millryte: id }).unwrap_or_default() + "\n";
    let mut hears = i.lock().hears.subscribe();
    let greeting = async {
        let _ = hears.wait_for(|h| *h).await;
        let mut tries = 0;
        let l = loop {
            match tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, i.with.port)).await {
                Ok(l) => break l,
                Err(e) => {
                    tries += 1;
                    if tries == 4 {
                        crate::tell!(
                            "millryte: no greeting for other Macs, port {}: {e}",
                            i.with.port
                        );
                        i.lock().port_wrong = Some(words::port_taken(i.with.port));
                    }
                    sleep(Duration::from_millis(500)).await;
                }
            }
        };
        if tries >= 4 {
            i.lock().port_wrong = None;
        }
        loop {
            match l.accept().await {
                Ok((mut c, SocketAddr::V4(a))) if (i.with.near)(*a.ip()) => {
                    // One after the other. It fits into the buffer of the socket, so nobody can make this wait.
                    let _ = timeout(Duration::from_secs(1), c.write_all(text.as_bytes())).await;
                }
                Ok(_) => {}
                // Out of files, for example. Do not spin.
                Err(_) => sleep(Duration::from_millis(200)).await,
            }
        }
    };
    tokio::select! {
        () = stop.notified() => {}
        () = greeting => {}
    }
}

impl Inner {
    /// One more attempt, counted before this Mac says anything from which the other end could work out the number. Gives which letting
    /// it belongs to.
    fn attempt(&self, id: &str) -> Result<u64, u32> {
        let mut s = self.lock();
        let s = &mut *s;
        let others = s.asking.iter().filter(|a| a.id != id).count();
        let w = s.window.as_mut().filter(|w| !w.refused.contains(id));
        let w = w.filter(|_| others < AT_ONCE).ok_or(why::NOT_JOINING)?;
        if w.attempts == 0 {
            s.window = None;
            s.wrong = Some(words::TOO_MANY.into());
            return Err(why::NOT_JOINING);
        }
        w.attempts -= 1;
        Ok(s.lettings)
    }

    /// Put the question on the screen. A second one from the same Mac takes the place of its first.
    fn question(
        &self,
        letting: u64,
        id: &str,
        name: &str,
        number: String,
    ) -> Option<(u64, watch::Receiver<Option<bool>>)> {
        let mut s = self.lock();
        if s.lettings != letting {
            return None;
        }
        s.asking.retain(|a| a.id != id);
        // Here again, and as one step with adding it: several could have been let in by `attempt` before the first one got here.
        if s.asking.len() >= AT_ONCE {
            return None;
        }
        s.tickets += 1;
        let ticket = s.tickets;
        let macs = s.book().map_or(&[][..], |b| &b.macs);
        let same_name = {
            // As they look on the screen.
            let shown = wire::letters(name);
            macs.iter()
                .any(|m| wire::letters(&m.name) == shown && m.id != id)
        };
        let (answer, rx) = watch::channel(None);
        s.asking.push(Ask {
            name: name.into(),
            shown: Asking {
                ticket,
                name: wire::letters(name),
                number,
                waits_for_other: false,
                adding: false,
                same_name,
            },
            id: id.into(),
            until: now() + self.with.pace.people,
            answer,
        });
        Some((ticket, rx))
    }

    /// Both users have said yes. The first time, `mac.json` begins to be there with this, and each tool has to start again to learn which
    /// Mac it is on. So everything is held still for that, and the question stays on the screen meanwhile.
    fn approve(self: &Arc<Self>, ticket: u64, conn: &Connection) -> Result<(), u32> {
        let known = || keep::file(&self.with.home).exists();
        if known() {
            return self.on_list(ticket);
        }
        aside(|| {
            let _one = self.first.lock().unwrap();
            if known() {
                return self.on_list(ticket);
            }
            // It can have waited for another approval that failed. No tool stops for a question that is gone, or for a Mac that is.
            let there = match self.lock().asked(ticket) {
                Some(a) if conn.close_reason().is_none() => {
                    a.until = a.until.max(now() + FIRST);
                    a.shown.waits_for_other = false;
                    a.shown.adding = true;
                    true
                }
                _ => false,
            };
            if !there {
                self.drop_question(ticket);
                return Err(why::REFUSED);
            }
            let mut done = Err(why::REFUSED);
            let held = (self.with.still)(&mut || {
                // It can have given up meanwhile.
                if conn.close_reason().is_none() {
                    done = self.on_list(ticket);
                }
            });
            if let Err(e) = held {
                crate::tell!("millryte: the first Mac could not be added: {e}");
                self.lock().wrong = Some(words::not_begun(&e));
                done = Err(why::NOT_SAVED);
            }
            if done.is_err() {
                self.drop_question(ticket);
            }
            done
        })
    }

    pub(super) fn on_list(self: &Arc<Self>, ticket: u64) -> Result<(), u32> {
        let mut s = self.lock();
        let s = &mut *s;
        let n = s.asking.iter().position(|a| a.shown.ticket == ticket);
        let a = s.asking.remove(n.ok_or(why::REFUSED)?);
        // This Mac has joined another one since the question came. With a list, its `mac.json` would count as damaged.
        if s.role() != Role::Records || s.is_moving() {
            self.settle(s);
            return Err(why::REFUSED);
        }
        let mac = Mac {
            id: a.id.clone(),
            name: a.name,
            // Also for one that was here before (D-2).
            sign_off: false,
            more: serde_json::Map::new(),
        };
        // Told no by mistake, this Mac would be let in at the next start.
        let saved = s.keep_or_find(self, |b| {
            b.macs.retain(|m| m.id != mac.id);
            b.macs.push(mac);
        });
        // One click lets one Mac join. Those that are on the screen already stay there.
        s.window = None;
        match &saved {
            Ok(()) => {
                s.no_warning(&a.id);
                s.approved_by.push((ticket, a.id));
            }
            Err(e) => s.wrong = Some(words::not_begun(&e.to_string())),
        }
        if saved.is_ok() {
            self.news(streams::News::Records);
        }
        self.settle(s);
        saved.map_err(|_| why::NOT_SAVED)
    }

    /// Whether the entry of this Mac is from this question, and not from a later one.
    fn is_by(&self, id: &str, ticket: u64) -> bool {
        self.lock().approval(id) == ticket
    }

    fn drop_question(self: &Arc<Self>, ticket: u64) {
        let mut s = self.lock();
        let s = &mut *s;
        s.asking.retain(|a| a.shown.ticket != ticket);
        self.settle(s);
    }
}

/// A Mac that nobody knows wants to join. An error is why the connection is closed.
async fn asked(i: &Arc<Inner>, conn: &Connection) -> Result<(), u32> {
    let cut = |_: Cut| why::WRONG;
    let line = i.with.pace.line;
    if i.lock().window.is_none() {
        return Err(why::NOT_JOINING);
    }
    let (mine, theirs) = match &i.lock().mode {
        Mode::Known(_, k) => (k.public(), net::id(conn).ok_or(why::WRONG)?),
        _ => return Err(why::NOT_JOINING),
    };
    if mine == theirs {
        // It has a copy of this Mac's key, so it is no other Mac.
        return Err(why::NOT_JOINING);
    }
    let id = hex(theirs.as_bytes());
    let late = |_| why::WRONG;
    let (mut to, from) = timeout(line, conn.accept_bi())
        .await
        .map_err(late)?
        .map_err(|_| why::WRONG)?;
    let mut lines = Lines::new(from, SHORT);
    let first = timeout(line, lines.next()).await.map_err(late)?;
    let Line::Join {
        speaks,
        name,
        commitment,
        ..
    } = first.map_err(cut)?
    else {
        return Err(why::WRONG);
    };
    let fits = matches!(wire::fits(i.speaks(), speaks), Fit::Fits(_));
    // One that does not fit gets a value that leads to nothing. It costs no attempt, because no number comes of it.
    let letting = if fits { i.attempt(&id)? } else { 0 };
    let value = number::random();
    let meet = Line::Meet {
        speaks: i.speaks(),
        millryte: crate::version(),
        name: (i.with.name)(),
        value: hex(&value),
    };
    wire::send(&mut to, &meet).await.map_err(cut)?;
    if !fits {
        let _ = timeout(line, conn.closed()).await;
        return Err(why::VERSIONS);
    }
    let second = timeout(line, lines.next()).await.map_err(late)?;
    let Line::Value(theirs_is) = second.map_err(cut)? else {
        return Err(why::WRONG);
    };
    let of_joining = wire::unhex(&theirs_is).ok_or(why::WRONG)?;
    if hex(&number::commitment(&theirs, &mine, &of_joining)) != commitment {
        return Err(why::WRONG);
    }
    let shown = number::number(&theirs, &mine, &of_joining, &value);
    let name = wire::clean(&name);
    let question = i.question(letting, &id, &name, shown);
    let (ticket, mut answer) = question.ok_or(why::NOT_JOINING)?;
    let (mut here, mut there) = (false, false);
    let question = answer.clone();
    while !(here && there) {
        let end = tokio::select! {
            // Without a sender the question is gone: too late, or the user has stopped it.
            a = answer.changed(), if !here => match a.map(|()| *answer.borrow()) {
                Ok(Some(true)) => { here = true; None }
                Ok(Some(false)) => Some(why::REFUSED),
                Ok(None) => None,
                Err(_) => Some(why::REFUSED),
            },
            l = lines.next(), if !there => match l {
                Ok(Line::Same) => { there = true; None }
                _ => Some(why::WRONG),
            },
            _ = conn.closed() => Some(why::DONE),
            // For when the user has said yes, and the question has gone since.
            () = gone(&question), if here => Some(why::REFUSED),
        };
        if let Some(n) = end {
            i.drop_question(ticket);
            return Err(n);
        }
    }
    i.approve(ticket, conn)?;
    // This fails if the other end has just gone. Whether it has left is looked at all the same: the Mac is on the list by now.
    if wire::send(&mut to, &Line::Approved).await.is_ok() {
        let _ = to.finish();
    }
    // The other end closes it, once it has saved that. Its tools stop first, and it counts its records.
    let _ = timeout(i.with.pace.waits, conn.closed()).await;
    // **Only this word takes it off the list again.** After any other end it can have joined, and would then be locked out.
    if left(conn) && i.is_by(&id, ticket) {
        // Its user gave up in the last moment, or its records could not be set aside.
        Link(i.clone()).remove(&id);
    }
    Ok(())
}

/// It says so itself, with its own key.
fn left(conn: &Connection) -> bool {
    net::closed(conn) == Some(why::LEFT)
}

async fn gone(a: &watch::Receiver<Option<bool>>) {
    let mut a = a.clone();
    while a.changed().await.is_ok() {}
}

/// A Mac that says it is approved.
async fn link(i: &Arc<Inner>, conn: Connection, stranger: Place<Ipv4Addr>) {
    let Some(id) = net::id(&conn).map(|id| hex(id.as_bytes())) else {
        return;
    };
    let only_moves = {
        // Looked up and noted as one step, so a Mac that is removed now is either not let in, or closed by `remove`.
        let mut s = i.lock();
        match s.lets(&id) {
            Lets::In => {}
            Lets::NotApproved => return conn.close(code(why::NOT_APPROVED), b"not approved"),
            Lets::NotNow => return conn.close(code(why::DONE), b""),
        }
        let only_moves = s.only_moves(&id);
        let open = Open {
            conn: conn.clone(),
            millryte: String::new(),
            fits: None,
            said_hello: false,
            only_moves,
        };
        if let Some(old) = s.open.insert(id.clone(), open) {
            old.conn.close(code(why::REPLACED), b"");
        }
        only_moves
    };
    // One that is here only because of a move counts as a stranger until it goes.
    let _stranger = only_moves.then_some(stranger);
    let said = timeout(i.with.pace.line, hello(i, only_moves, &conn)).await;
    let (fit, millryte) = match said {
        Ok(Ok(f)) => f,
        _ => {
            conn.close(code(why::WRONG), b"");
            return forget(i, &id, &conn);
        }
    };
    let update = Update::of(fit);
    if let Some(o) = i.lock().open.get_mut(&id) {
        if o.conn.stable_id() == conn.stable_id() {
            o.said_hello = true;
            o.millryte.clone_from(&millryte);
            o.fits = update;
        }
    }
    if update.is_some() {
        // The other one works it out from the same lines. What does not fit stays on the screen until it is tried again.
        let _ = timeout(i.with.pace.line, conn.closed()).await;
        return conn.close(code(why::VERSIONS), b"");
    }
    if i.with.calls.is_some() || i.can_move() {
        streams::take(i, &id, &millryte, &conn);
    }
    conn.closed().await;
    if left(&conn) {
        let still = i
            .lock()
            .open
            .get(&id)
            .is_some_and(|o| o.conn.stable_id() == conn.stable_id());
        if still {
            Link(i.clone()).remove(&id);
        }
    }
    // Also after `remove`: it does nothing while this Mac gives its records away, because its list is in the line then.
    forget(i, &id, &conn);
}

/// Only this connection: the same Mac may have a newer one.
fn forget(i: &Inner, id: &str, conn: &Connection) {
    let mut s = i.lock();
    if s.open
        .get(id)
        .is_some_and(|o| o.conn.stable_id() == conn.stable_id())
    {
        s.open.remove(id);
    }
}

/// Whether its version fits, and which Millryte it has.
async fn hello(i: &Inner, only_moves: bool, conn: &Connection) -> Result<(Fit, String), Cut> {
    let (mut to, from) = conn.accept_bi().await.map_err(|_| Cut)?;
    let Line::Hello(h) = Lines::new(from, wire::HELLO).next().await? else {
        return Err(Cut);
    };
    let fit = wire::fits(i.speaks(), h.speaks);
    if matches!(fit, Fit::Fits(_)) && (i.with.calls.is_some() || i.can_move()) {
        // Before the answer, or the first call of the other Mac could come too early for it.
        // One that may only ask how a move stands could hold up a third of all calls with silent streams otherwise.
        let most = match only_moves {
            true => super::carry::OF_ONE_MOVE,
            false => streams::OF_ONE,
        };
        conn.set_max_concurrent_bi_streams((most as u32).into());
    }
    let mine = i.hello(find::my_host(), only_moves);
    wire::send(&mut to, &Line::Hello(mine)).await?;
    let _ = to.finish();
    Ok((fit, h.millryte))
}
