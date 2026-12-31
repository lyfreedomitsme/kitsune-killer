//! CPUI handles both app termination and window close in close_requested.
//! Send the red button through the same hide path as the sidebar instead.
use cpui::Waker;
use objc2::{
    ClassType, DeclaredClass, declare_class, msg_send_id, mutability, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::{NSApplication, NSWindowButton};
use objc2_foundation::{MainThreadMarker, NSObject};
use std::cell::Cell;

pub(super) struct State {
    pending: Cell<bool>,
    wake: Waker,
}

declare_class!(
    pub(super) struct HideAction;

    unsafe impl ClassType for HideAction {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "KKHideMainWindowAction";
    }

    impl DeclaredClass for HideAction {
        type Ivars = State;
    }

    unsafe impl HideAction {
        #[method(kkHideWindow:)]
        fn hide_window(&self, _sender: Option<&AnyObject>) {
            self.ivars().pending.set(true);
            self.ivars().wake.wake();
        }
    }
);

impl HideAction {
    pub fn install(wake: Waker) -> Option<Retained<Self>> {
        let mtm = MainThreadMarker::new()?;
        let windows = NSApplication::sharedApplication(mtm).windows();
        let window = windows
            .iter()
            .find(|win| win.title().to_string() == "Kitsune Killer")?;
        let button = window.standardWindowButton(NSWindowButton::NSWindowCloseButton)?;
        let this = mtm.alloc().set_ivars(State {
            pending: Cell::new(false),
            wake,
        });
        // SAFETY: NSObject.init runs on the main thread. The desktop retains
        // the action because NSControl holds a non-owning target reference.
        unsafe {
            let action: Retained<Self> = msg_send_id![super(this), init];
            button.setTarget(Some(&action));
            button.setAction(Some(sel!(kkHideWindow:)));
            Some(action)
        }
    }

    pub fn take_request(&self) -> bool {
        self.ivars().pending.replace(false)
    }
}
