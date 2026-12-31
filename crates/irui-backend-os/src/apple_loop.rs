//! Core Foundation integration shared by AppKit and UIKit. No periodic idle tick.
use crate::HostError;
use std::ffi::c_void;
use std::time::Instant;

#[repr(C)]
struct Context {
    version: isize,
    info: *mut c_void,
    retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<unsafe extern "C" fn(*const c_void)>,
    description: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopWakeUp(loop_ref: *mut c_void);
    #[cfg(target_os = "macos")]
    fn CFRunLoopStop(loop_ref: *mut c_void);
    fn CFRunLoopObserverCreate(
        allocator: *const c_void,
        activities: usize,
        repeats: u8,
        order: isize,
        callback: unsafe extern "C" fn(*mut c_void, usize, *mut c_void),
        context: *const Context,
    ) -> *mut c_void;
    fn CFRunLoopAddObserver(loop_ref: *mut c_void, observer: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveObserver(loop_ref: *mut c_void, observer: *mut c_void, mode: *const c_void);
    fn CFRunLoopTimerCreate(
        allocator: *const c_void,
        fire: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callback: unsafe extern "C" fn(*mut c_void, *mut c_void),
        context: *const Context,
    ) -> *mut c_void;
    fn CFRunLoopAddTimer(loop_ref: *mut c_void, timer: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveTimer(loop_ref: *mut c_void, timer: *mut c_void, mode: *const c_void);
    fn CFRunLoopTimerSetNextFireDate(timer: *mut c_void, fire: f64);
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFRelease(value: *const c_void);
    static kCFRunLoopCommonModes: *const c_void;
}

/// One host loop turn: None deadline means sleep until a native event or wakeup.
pub(crate) struct LoopStep {
    pub running: bool,
    pub deadline: Option<Instant>,
}

struct State {
    pump: Box<dyn FnMut() -> Result<LoopStep, HostError>>,
    stop: Box<dyn FnMut()>,
    error: Option<HostError>,
    timer: *mut c_void,
    running: bool,
}

unsafe extern "C" fn observe(_: *mut c_void, _: usize, info: *mut c_void) {
    // SAFETY: AppleLoop keeps the boxed State stable until observer/timer removal.
    let state = unsafe { &mut *info.cast::<State>() };
    if !state.running {
        return;
    }
    let next = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (state.pump)()))
        .unwrap_or_else(|_| {
            Err(HostError::Runtime(
                "native application callback panicked".into(),
            ))
        });
    match next {
        Ok(step) if step.running => {
            let delay = step.deadline.map(|deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs_f64()
            });
            // SAFETY: timer is owned by the same AppleLoop and used on its main thread.
            unsafe {
                CFRunLoopTimerSetNextFireDate(
                    state.timer,
                    delay.map_or(1.0e20, |delay| CFAbsoluteTimeGetCurrent() + delay),
                );
            }
        }
        Ok(_) => {
            state.running = false;
            (state.stop)();
        }
        Err(error) => {
            eprintln!("irui native host: {error}");
            state.error = Some(error);
            state.running = false;
            (state.stop)();
        }
    }
}

unsafe extern "C" fn timer(_: *mut c_void, _: *mut c_void) {
    // The timer only wakes the loop. The before-waiting observer pumps the app,
    // outside event dispatch, and reschedules the next actual app deadline.
}

/// Main-loop integration. The owner must live on the main thread until the
/// platform event loop returns or its application delegate is destroyed.
pub(crate) struct AppleLoop {
    state: Box<State>,
    observer: *mut c_void,
    timer: *mut c_void,
}

impl AppleLoop {
    pub fn install(
        pump: impl FnMut() -> Result<LoopStep, HostError> + 'static,
        stop: impl FnMut() + 'static,
    ) -> Result<Self, HostError> {
        if objc2::MainThreadMarker::new().is_none() {
            return Err(HostError::Runtime(
                "native Apple loop requires the process main thread".into(),
            ));
        }
        let mut state = Box::new(State {
            pump: Box::new(pump),
            stop: Box::new(stop),
            error: None,
            timer: std::ptr::null_mut(),
            running: true,
        });
        let context = Context {
            version: 0,
            info: (&mut *state as *mut State).cast(),
            retain: None,
            release: None,
            description: None,
        };
        // SAFETY: context info points to our stable box; Core Foundation copies
        // the context and callbacks remain registered only while this owner lives.
        let (observer, timer) = unsafe {
            (
                CFRunLoopObserverCreate(std::ptr::null(), 1 << 5, 1, 0, observe, &context),
                CFRunLoopTimerCreate(std::ptr::null(), 1.0e20, 1.0e20, 0, 0, timer, &context),
            )
        };
        if observer.is_null() || timer.is_null() {
            // SAFETY: release only successfully created Core Foundation objects.
            unsafe {
                if !observer.is_null() {
                    CFRelease(observer);
                }
                if !timer.is_null() {
                    CFRelease(timer);
                }
            }
            return Err(HostError::Runtime(
                "could not register native run-loop callbacks".into(),
            ));
        }
        state.timer = timer;
        // SAFETY: all registrations occur on the main loop and own valid objects.
        unsafe {
            CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
            CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
        }
        Ok(Self {
            state,
            observer,
            timer,
        })
    }

    pub fn take_error(&mut self) -> Option<HostError> {
        self.state.error.take()
    }
}

impl Drop for AppleLoop {
    fn drop(&mut self) {
        // SAFETY: owner is main-thread-only; remove callbacks before freeing their
        // context box, then release the retained Core Foundation objects.
        unsafe {
            CFRunLoopRemoveObserver(CFRunLoopGetMain(), self.observer, kCFRunLoopCommonModes);
            CFRunLoopRemoveTimer(CFRunLoopGetMain(), self.timer, kCFRunLoopCommonModes);
            CFRelease(self.observer);
            CFRelease(self.timer);
        }
    }
}

pub(crate) fn wake() {
    // SAFETY: the process main run loop has process lifetime and WakeUp is thread-safe.
    unsafe {
        CFRunLoopWakeUp(CFRunLoopGetMain());
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn stop() {
    // SAFETY: called on the main thread after NSApplication::stop so an observer
    // closing the last window cannot leave AppKit waiting for another event.
    unsafe {
        CFRunLoopStop(CFRunLoopGetMain());
        CFRunLoopWakeUp(CFRunLoopGetMain());
    }
}
