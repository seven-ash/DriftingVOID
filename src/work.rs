// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Ash (seven-ash). Additional terms (AGPL-3.0 section 7): see NOTICE.

//! Slow work off the interface's thread. A task runs on its lane's thread and
//! gives back what is to be done with its result, which the interface does
//! between two frames when nothing is being dragged. Tasks of one lane run
//! and land in the order they were given; lanes do not wait for each other.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

/// What to do with a result, on the interface's thread.
pub type Apply<A> = Box<dyn FnOnce(&mut A) + Send>;
type Task<A> = Box<dyn FnOnce() -> Apply<A> + Send>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    /// Files and pictures coming into the document.
    Import,
    /// Selection tools and 선 찾기.
    Pick,
    /// Pictures leaving the app (files, the clipboard). They hold a copy of
    /// the document, so they finish whatever is open by then.
    Out,
}

struct Done<A> {
    lane: Lane,
    epoch: u64,
    /// None: dropped before it ran (its document was left).
    apply: Option<Apply<A>>,
}

pub struct Works<A: 'static> {
    ctx: egui::Context,
    /// What to do when a task panicked.
    failed: fn(&mut A),
    lanes: [Option<Sender<(u64, Task<A>)>>; 3],
    busy: [usize; 3],
    tx: Sender<Done<A>>,
    rx: Receiver<Done<A>>,
    epoch: Arc<AtomicU64>,
    ready: VecDeque<(Lane, Apply<A>)>,
}

impl<A: 'static> Works<A> {
    pub fn new(ctx: egui::Context, failed: fn(&mut A)) -> Self {
        let (tx, rx) = channel();
        Self { ctx, failed, lanes: [None, None, None], busy: [0; 3], tx, rx, epoch: Default::default(), ready: VecDeque::new() }
    }

    pub fn run(&mut self, lane: Lane, task: impl FnOnce() -> Apply<A> + Send + 'static) {
        let l = lane as usize;
        if self.lanes[l].is_none() {
            let (tx, rx) = channel::<(u64, Task<A>)>();
            let (out, now, ctx, failed) = (self.tx.clone(), self.epoch.clone(), self.ctx.clone(), self.failed);
            std::thread::spawn(move || {
                for (epoch, task) in rx {
                    let left = lane != Lane::Out && epoch != now.load(Ordering::Acquire);
                    let apply = (!left).then(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(task)).unwrap_or_else(|_| Box::new(failed)));
                    if out.send(Done { lane, epoch, apply }).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
            self.lanes[l] = Some(tx);
        }
        let sent = self.lanes[l].as_ref().is_some_and(|tx| tx.send((self.epoch.load(Ordering::Acquire), Box::new(task))).is_ok());
        self.busy[l] += sent as usize;
    }

    /// The document is left: what was under way for it comes to nothing.
    pub fn leave(&mut self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.ready.retain(|(lane, _)| *lane == Lane::Out);
    }

    fn take(&mut self, d: Done<A>) {
        self.busy[d.lane as usize] -= 1;
        let here = d.lane == Lane::Out || d.epoch == self.epoch.load(Ordering::Acquire);
        if let Some(a) = d.apply.filter(|_| here) {
            self.ready.push_back((d.lane, a));
        }
    }

    /// The next result to take in. `hold`: the document is in someone's hands
    /// (a drag, a question on screen); only what does not touch it comes.
    pub fn next(&mut self, hold: bool) -> Option<Apply<A>> {
        while let Ok(d) = self.rx.try_recv() {
            self.take(d);
        }
        let i = self.ready.iter().position(|(lane, _)| !hold || *lane == Lane::Out)?;
        self.ready.remove(i).map(|x| x.1)
    }

    /// Results came while the document was held, and wait to be taken in.
    pub fn has_ready(&self) -> bool {
        !self.ready.is_empty()
    }

    /// Something is still running on `lane` (None: on any).
    pub fn busy(&self, lane: Option<Lane>) -> bool {
        lane.map_or_else(|| self.busy.iter().any(|b| *b > 0), |l| self.busy[l as usize] > 0)
    }

    /// Waits for the next task to end.
    pub fn wait(&mut self) {
        if self.busy(None) {
            if let Ok(d) = self.rx.recv() {
                self.take(d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type W = Works<Vec<i32>>;

    fn works() -> W {
        Works::new(egui::Context::default(), |v| v.push(-1))
    }

    fn drain(w: &mut W, v: &mut Vec<i32>, hold: bool) {
        while w.busy(None) {
            w.wait();
        }
        while let Some(a) = w.next(hold) {
            a(v);
        }
    }

    #[test]
    fn results_land_in_order_past_a_panic() {
        let (mut w, mut v) = (works(), Vec::new());
        let (go, wait) = channel::<()>();
        w.run(Lane::Pick, move || {
            let _ = wait.recv();
            Box::new(|v| v.push(1))
        });
        w.run(Lane::Pick, || panic!("a task that fails (expected in this test)"));
        w.run(Lane::Pick, || Box::new(|v| v.push(3)));
        drop(go);
        drain(&mut w, &mut v, false);
        assert_eq!(v, [1, -1, 3]);
    }

    #[test]
    fn a_left_document_gets_nothing_but_pictures_still_leave() {
        let (mut w, mut v) = (works(), Vec::new());
        let (go, wait) = channel::<()>();
        w.run(Lane::Import, move || {
            let _ = wait.recv();
            Box::new(|v| v.push(1))
        });
        w.run(Lane::Import, || Box::new(|v| v.push(2)));
        w.run(Lane::Out, || Box::new(|v| v.push(3)));
        w.leave();
        w.run(Lane::Import, || Box::new(|v| v.push(4)));
        drop(go);
        // held: only the picture leaving is told of; then the new document's
        drain(&mut w, &mut v, true);
        assert_eq!(v, [3]);
        assert!(w.has_ready(), "the held one is still there to ask for a frame");
        drain(&mut w, &mut v, false);
        assert_eq!(v, [3, 4]);
        assert!(!w.has_ready());
    }
}
