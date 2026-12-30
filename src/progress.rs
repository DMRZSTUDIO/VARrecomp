//! One progress snapshot per worker. No queue of per-chunk events; slow frames
//! read the latest values directly. Non-UI archive calls need no listener.
use std::{
    cell::RefCell,
    marker::PhantomData,
    rc::Rc,
    sync::{Arc, Mutex},
};

type Snapshot = (&'static str, u64, u64);

#[derive(Debug, Clone, Default)]
pub struct Progress(Arc<Mutex<(usize, Snapshot)>>);

thread_local! {
    static SINK: RefCell<Option<Progress>> = const { RefCell::new(None) };
}

#[must_use]
pub struct Scope(Option<Progress>, PhantomData<Rc<()>>);

impl Drop for Scope {
    fn drop(&mut self) {
        SINK.set(self.0.take());
    }
}

impl Progress {
    pub fn install(&self) -> Scope {
        Scope(SINK.replace(Some(self.clone())), PhantomData)
    }
    pub fn snapshot(&self) -> Snapshot {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1
    }
    pub fn reset(&self) {
        self.start_task(0);
    }
    pub(crate) fn start_task(&self, ordinal: usize) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = (ordinal, ("", 0, 0));
    }
    /// The UI event queue may lag the worker. Do not show file B's phase
    /// beside file A's name. Slot zero is reserved for batch-wide progress.
    pub(crate) fn for_task(&self, ordinal: usize) -> Snapshot {
        let (active, snapshot) = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        if active == 0 || active == ordinal {
            snapshot
        } else {
            ("", 0, 0)
        }
    }
}

pub fn begin(stage: &'static str, total: u64) {
    SINK.with_borrow(|sink| {
        if let Some(progress) = sink {
            progress.0.lock().unwrap_or_else(|e| e.into_inner()).1 = (stage, 0, total);
        }
    });
}

pub fn advance(bytes: u64) {
    SINK.with_borrow(|sink| {
        if let Some(progress) = sink {
            let mut state = progress.0.lock().unwrap_or_else(|e| e.into_inner());
            let snapshot = &mut state.1;
            snapshot.1 = snapshot.1.saturating_add(bytes).min(snapshot.2);
        }
    });
}

#[test]
fn progress_never_crosses_task_boundaries() {
    let display = Progress::default();
    let _guard = display.install();
    begin("preflight", 3);
    assert_eq!(display.for_task(1).0, "preflight");
    display.start_task(2);
    begin("repack", 10);
    advance(3);
    assert_eq!(display.for_task(1), ("", 0, 0));
    assert_eq!(display.for_task(2), ("repack", 3, 10));
}

#[test]
fn scope_is_worker_local_and_never_runs_past_total() {
    let display = Progress::default();
    {
        let _scope = display.install();
        begin("verify", 10);
        std::thread::spawn(|| advance(3)).join().unwrap();
        advance(4);
        assert_eq!(display.snapshot(), ("verify", 4, 10));
        advance(20);
        assert_eq!(display.snapshot(), ("verify", 10, 10));
    }
    display.reset();
    begin("backup", 1);
    assert_eq!(display.snapshot(), ("", 0, 0));
}
