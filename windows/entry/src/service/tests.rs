use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::*;

/// 偽の本体と、呼ばれた順番。
#[derive(Default)]
struct World {
    newest: RefCell<Option<String>>,
    log: RefCell<Vec<String>>,
}

impl World {
    fn publish(&self, version: &str) {
        self.newest.replace(Some(version.to_owned()));
    }

    fn take_log(&self) -> Vec<String> {
        self.log.take()
    }
}

struct Shelf(Rc<World>);

impl Versions for Shelf {
    fn newest(&self) -> Option<String> {
        self.0.newest.borrow().clone()
    }

    fn load(&self, version: &str) -> Result<ITfTextInputProcessorEx> {
        if version == "unreadable" {
            return Err(E_FAIL.into());
        }
        Ok(Fake(Bound::new((self.0.clone(), version.to_owned()))).into())
    }
}

#[implement(ITfTextInputProcessorEx, Agile = false)]
struct Fake(Bound<(Rc<World>, String)>);

impl Fake_Impl {
    fn log(&self, event: &str) {
        let (world, version) = &*self.0;
        world.log.borrow_mut().push(format!("{version} {event}"));
    }
}

impl ITfTextInputProcessor_Impl for Fake_Impl {
    fn Activate(&self, _: Ref<ITfThreadMgr>, _: u32) -> Result<()> {
        unreachable!()
    }

    fn Deactivate(&self) -> Result<()> {
        self.log("off");
        Ok(())
    }
}

impl ITfTextInputProcessorEx_Impl for Fake_Impl {
    fn ActivateEx(&self, manager: Ref<ITfThreadMgr>, client: u32, _: u32) -> Result<()> {
        if self.0.1 == "broken" {
            return Err(E_FAIL.into());
        }
        self.log("on");
        // 本物の本体と同じく、動いている状態で始める。
        let (compartment, _) = open_close(manager.unwrap()).unwrap_or_else(|| unsafe {
            let compartments: ITfCompartmentMgr = manager.unwrap().cast().unwrap();
            let id = &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE;
            (compartments.GetCompartment(id).unwrap(), false)
        });
        unsafe { compartment.SetValue(client, &VARIANT::from(1)) }
    }
}

struct App {
    world: Rc<World>,
    entry: ITfTextInputProcessorEx,
    manager: ITfThreadMgr,
    client: u32,
}

impl App {
    fn new(version: &str) -> Self {
        let world = Rc::new(World::default());
        world.publish(version);
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap();
            let manager: ITfThreadMgr =
                CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).unwrap();
            let mut client = 0;
            (manager.cast::<ITfThreadMgrEx>().unwrap())
                .ActivateEx(&mut client, TF_TMAE_NOACTIVATETIP)
                .unwrap();
            Self {
                entry: Entry::new(Shelf(world.clone())).into(),
                world,
                manager,
                client,
            }
        }
    }

    fn activate(&self) -> Result<()> {
        unsafe { self.entry.ActivateEx(&self.manager, self.client, 0) }
    }

    fn deactivate(&self) {
        unsafe { self.entry.Deactivate() }.unwrap();
    }

    fn come_to_front(&self) {
        let focus: ITfThreadFocusSink = self.entry.cast().unwrap();
        unsafe { focus.OnSetThreadFocus() }.unwrap();
    }

    fn settle(&self) {
        let mut message = MSG::default();
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
        }
    }

    fn set_open(&self, is_open: bool) {
        let (compartment, _) = open_close(&self.manager).unwrap();
        unsafe { compartment.SetValue(self.client, &VARIANT::from(i32::from(is_open))) }.unwrap();
    }

    fn is_open(&self) -> bool {
        open_close(&self.manager).unwrap().1
    }
}

#[test]
fn a_new_version_takes_over_when_the_app_comes_to_the_front() {
    let app = App::new("1");
    app.activate().unwrap();
    assert_eq!(app.world.take_log(), ["1 on"]);
    app.come_to_front();
    app.settle();
    assert!(app.world.take_log().is_empty());

    app.world.publish("2");
    app.come_to_front();
    app.come_to_front();
    // 通知の途中では替えない。
    assert!(app.world.take_log().is_empty());
    app.settle();
    assert_eq!(app.world.take_log(), ["1 off", "2 on"]);

    app.deactivate();
    assert_eq!(app.world.take_log(), ["2 off"]);
}

#[test]
fn an_app_that_starts_or_switches_back_gets_the_newest_version() {
    let app = App::new("1");
    app.activate().unwrap();
    app.deactivate();
    app.world.publish("2");
    app.activate().unwrap();
    assert_eq!(app.world.take_log(), ["1 on", "1 off", "2 on"]);
}

#[test]
fn aun_stays_off_or_on_through_the_change() {
    for is_open in [false, true] {
        let app = App::new("1");
        app.activate().unwrap();
        app.set_open(is_open);
        app.world.publish("2");
        app.come_to_front();
        app.settle();
        assert_eq!(app.world.take_log().last().unwrap(), "2 on");
        assert_eq!(app.is_open(), is_open);
        app.deactivate();
    }
}

#[test]
fn the_running_version_stays_when_the_new_one_does_not_work() {
    let app = App::new("1");
    app.activate().unwrap();
    app.world.take_log();

    app.world.publish("unreadable");
    app.come_to_front();
    app.settle();
    assert!(app.world.take_log().is_empty());

    app.world.publish("broken");
    app.come_to_front();
    app.settle();
    assert_eq!(app.world.take_log(), ["1 off", "1 on"]);
    app.come_to_front();
    app.settle();
    assert!(app.world.take_log().is_empty());

    app.world.publish("2");
    app.come_to_front();
    app.settle();
    assert_eq!(app.world.take_log(), ["1 off", "2 on"]);
    app.deactivate();
}

#[test]
fn nothing_changes_after_the_app_leaves_aun() {
    let app = App::new("1");
    app.activate().unwrap();
    app.world.publish("2");
    app.come_to_front();
    app.deactivate();
    app.settle();
    assert_eq!(app.world.take_log(), ["1 on", "1 off"]);
    app.come_to_front();
    drop(app.entry);
}

#[test]
fn without_any_version_aun_does_not_start() {
    let app = App::new("unreadable");
    assert!(app.activate().is_err());
    app.deactivate();
}
