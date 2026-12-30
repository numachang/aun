//! パニックと、別のスレッドからの呼び出しから、アプリを守る。

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread::{self, ThreadId};

#[cfg(not(panic = "unwind"))]
compile_error!("アプリを落とさないように、パニックを巻き戻して受け止める");

/// パニックしたら`fallback`を返す。Windowsから呼ばれる入り口は、すべてここを通る。
pub fn catch<R>(fallback: R, run: impl FnOnce() -> R) -> R {
    // `run`が途中で壊した状態は、`Guard`が捨てる。
    catch_unwind(AssertUnwindSafe(run)).unwrap_or(fallback)
}

/// 1つの入力サービスの入り口。一度パニックしたら、その入力をやめ、止まったままになる。
pub struct Guard {
    stopped: Cell<bool>,
    abandon: Box<dyn Fn()>,
}

impl Guard {
    /// `abandon`は、パニックしたときに入力を捨てる。
    pub fn new(abandon: impl Fn() + 'static) -> Self {
        Self {
            stopped: Cell::new(false),
            abandon: Box::new(abandon),
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.get()
    }

    pub fn enter<R>(&self, fallback: R, run: impl FnOnce() -> R) -> R {
        match catch(None, || Some(run())) {
            Some(result) => result,
            None => {
                self.stopped.set(true);
                catch((), || (self.abandon)());
                fallback
            }
        }
    }
}

/// 作ったスレッドだけで使える値。ほかのスレッドから使うとパニックする。
pub struct Bound<T> {
    thread: ThreadId,
    value: ManuallyDrop<T>,
}

// SAFETY: 中の値には、作ったスレッドからしか届かない。`deref`と`drop`が確かめる。
unsafe impl<T> Send for Bound<T> {}
// SAFETY: `Send`と同じ。
unsafe impl<T> Sync for Bound<T> {}

impl<T> Bound<T> {
    pub fn new(value: T) -> Self {
        Self {
            thread: thread::current().id(),
            value: ManuallyDrop::new(value),
        }
    }
}

impl<T> Deref for Bound<T> {
    type Target = T;

    fn deref(&self) -> &T {
        assert_eq!(
            self.thread,
            thread::current().id(),
            "作ったスレッドの外から使った"
        );
        &self.value
    }
}

impl<T> Drop for Bound<T> {
    fn drop(&mut self) {
        // 参照を最後に手放すのが、別のスレッドのことがある。そのときは、中の値を捨てずに残す。
        if self.thread == thread::current().id() {
            // SAFETY: この後、`value`には触らない。
            unsafe { ManuallyDrop::drop(&mut self.value) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    #[test]
    fn a_panic_drops_the_input_and_stops_the_guard() {
        let dropped = Rc::new(Cell::new(0));
        let count = dropped.clone();
        let guard = Guard::new(move || count.set(count.get() + 1));
        assert_eq!(guard.enter(1, || 2), 2);
        assert!(!guard.is_stopped());
        assert_eq!(guard.enter(1, || panic!("試験")), 1);
        assert!(guard.is_stopped());
        assert_eq!(dropped.get(), 1);
    }

    #[test]
    fn a_panic_while_dropping_the_input_does_not_escape() {
        let guard = Guard::new(|| panic!("試験"));
        assert_eq!(guard.enter(1, || panic!("試験")), 1);
        assert!(guard.is_stopped());
    }

    #[test]
    fn a_bound_value_is_out_of_reach_from_another_thread() {
        let value = Bound::new(Cell::new(1));
        assert_eq!(value.get(), 1);
        let reached = thread::scope(|scope| scope.spawn(|| value.get()).join());
        assert!(reached.is_err());
    }

    #[test]
    fn a_bound_value_is_left_alone_when_released_on_another_thread() {
        let value = Rc::new(1);
        let bound = Bound::new(value.clone());
        thread::spawn(move || drop(bound)).join().unwrap();
        assert_eq!(Rc::strong_count(&value), 2);
        drop(Bound::new(value.clone()));
        assert_eq!(Rc::strong_count(&value), 2);
    }
}
