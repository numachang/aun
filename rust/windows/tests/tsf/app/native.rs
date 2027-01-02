//! 64ビット版DLLを登録せず、実際のTSF文書に入力する。
use super::*;
use std::time::Instant;
use windows::Win32::System::LibraryLoader::*;

fn load(folder: &std::path::Path) -> IClassFactory {
    load_timed(folder).0
}

fn load_timed(folder: &std::path::Path) -> (IClassFactory, Instant) {
    let path = folder.join("aun_windows.dll");
    let blood = GUID::from_u128(0x00c9dd11_cdda_4c03_b167_5f622f6a54e9);
    let rust = GUID::from_u128(0x3e3c8ae6_dd5d_4203_8d95_453a4c290ea2);
    type GetClassObject =
        unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut std::ffi::c_void) -> HRESULT;
    // SAFETY: 試験用パッケージの標準COMエントリ。試験中にDLLは解放しない。
    unsafe {
        let module = LoadLibraryExW(
            &HSTRING::from(path.as_path()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .unwrap();
        let mapped = Instant::now();
        let address = GetProcAddress(module, s!("DllGetClassObject")).unwrap();
        let get_class_object: GetClassObject = std::mem::transmute(address);
        let mut factory = std::ptr::null_mut();
        let result = get_class_object(&blood, &IClassFactory::IID, &mut factory);
        // Rust版と共存対応前のBlood版には従来のクラスIDを使う。
        if result == CLASS_E_CLASSNOTAVAILABLE {
            get_class_object(&rust, &IClassFactory::IID, &mut factory)
                .ok()
                .unwrap();
        } else {
            result.ok().unwrap();
        }
        (IClassFactory::from_raw(factory), mapped)
    }
}

fn editor(factory: &IClassFactory) -> App {
    let service = unsafe { factory.CreateInstance(None::<&IUnknown>) }.unwrap();
    App::with_service(service, Arc::new(AtomicBool::new(false)))
}

fn directory() -> PathBuf {
    let folder = PathBuf::from(std::env::var_os("AUN_BLOOD_DIR").unwrap());
    assert!(folder.is_absolute());
    folder
}

#[test]
#[ignore = "AUN_BLOOD_DIR に64ビットBlood版のフォルダーが必要"]
fn native_document() {
    thread::spawn(|| {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let factory = load(&directory());
        let app = editor(&factory);
        for scope in [
            IS_PASSWORD,
            IS_NUMERIC_PASSWORD,
            IS_NUMERIC_PIN,
            IS_ALPHANUMERIC_PIN,
            IS_ALPHANUMERIC_PIN_SET,
        ] {
            app.field.owner.scope.set(ScopeAnswer::Scope(scope));
            for k in [VK_A, VK_1, VK_KANJI, VK_NONCONVERT] {
                assert!(!app.press(k));
            }
        }
        app.field.owner.scope.set(ScopeAnswer::Scope(IS_PRIVATE));
        app.enter("ka");
        assert!(app.press(VK_F7));
        assert_eq!(app.shown(), "<カ>");
        assert!(app.press(VK_ESCAPE));
        if app.field.composing().is_some() {
            assert!(app.press(VK_ESCAPE));
        }
        app.assert_ended("");
        app.field.owner.scope.set(ScopeAnswer::Nothing);
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
        assert!(app.press(VK_SPACE));
        assert_eq!(app.shown(), "[公園]");
        assert!(app.press_character('3'));
        assert!(app.press(VK_RETURN));
        app.assert_ended("講演");
        assert!(app.press_character('?'));
        app.assert_ended("講演？");
        assert!(!app.press_character('/'));
        app.field.write("OK");
        assert!(!app.press_character('?'));
        app.assert_ended("講演？OK");
        app.field.clear();
        for (keys, before, text) in [
            ("[]", "「", "「」"),
            ("tesuto()", "「テスト（", "「テスト（）」"),
            ("()", "「テスト（（", "「テスト（（））」"),
        ] {
            app.enter(keys);
            app.assert_ended(text);
            assert_eq!(app.field.around_caret().0, before);
        }
        app.deactivate();
    })
    .join()
    .unwrap();
}

#[test]
#[ignore = "64ビットBlood版の再有効化後に、以前のタイマー通知を配送する"]
fn native_reactivate() {
    thread::spawn(|| {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let factory = load(&directory());
        let mut app = editor(&factory);
        app.enter("kouen");
        let next_timer = || {
            let mut message = MSG::default();
            let start = Instant::now();
            while !unsafe { PeekMessageW(&mut message, None, WM_TIMER, WM_TIMER, PM_REMOVE) }
                .as_bool()
            {
                assert!(start.elapsed() < std::time::Duration::from_secs(2));
                thread::sleep(std::time::Duration::from_millis(5));
            }
            message
        };
        let old = next_timer();
        assert!(old.hwnd.is_invalid());
        assert!(app.press(VK_ESCAPE));
        app.deactivate();
        app.service = unsafe { factory.CreateInstance(None::<&IUnknown>) }.unwrap();
        app.keys = app.service.cast().unwrap();
        app.activate();
        app.enter("ka");
        unsafe { DispatchMessageW(&old) };
        assert_eq!(app.shown(), "<か>");
        let current = next_timer();
        assert!(current.hwnd.is_invalid());
        assert!(app.press(VK_ESCAPE));
        app.assert_ended("");
        app.deactivate();
    })
    .join()
    .unwrap();
}

#[test]
#[ignore = "同じフォルダーから起動したsmallの常駐プロセスが必要"]
fn native_model() {
    thread::spawn(|| {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let factory = load(&directory());
        let app = editor(&factory);
        app.field.write("工場の生産が追いつかない。");
        app.enter("atarashiikikaiwosagasu.");
        assert_eq!(app.field.composing().as_deref(), Some("新しい機会を探す。"));
        let start = Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(2) {
            app.settle();
            if app.field.composing().as_deref() == Some("新しい機械を探す。") {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        println!("correction_us {}", start.elapsed().as_micros());
        assert_eq!(app.field.composing().as_deref(), Some("新しい機械を探す。"));
        assert!(app.press(VK_RETURN));
        app.assert_ended("工場の生産が追いつかない。新しい機械を探す。");
        // タイマーを待たずに確定しても、モデルの答えを取り込む。
        app.field.clear();
        app.field.write("工場の生産が追いつかない。");
        app.enter("atarashiikikaiwosagasu.");
        assert_eq!(app.field.composing().as_deref(), Some("新しい機会を探す。"));
        assert!(app.press(VK_RETURN));
        app.assert_ended("工場の生産が追いつかない。新しい機械を探す。");
        app.deactivate();
    })
    .join()
    .unwrap();
}

#[test]
#[ignore = "版別フォルダーを指定し、DLLごとに新しいプロセスで実行"]
fn native_fresh() {
    thread::spawn(|| {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let folder = directory();
        let mut app = App::new(None, None, None, Arc::new(AtomicBool::new(false)));
        app.deactivate();
        let modules = [
            "propsys.dll",
            "dwmapi.dll",
            "ws2_32.dll",
            "bcrypt.dll",
            "vcruntime140.dll",
        ];
        let loaded_modules = || {
            modules.map(|name| {
                // SAFETY: 読み込み済みの確認だけを行い、ハンドルは使わない。
                unsafe { GetModuleHandleW(&HSTRING::from(name)) }.is_ok()
            })
        };
        let before = loaded_modules();
        let probe = || {
            if std::env::var_os("AUN_FAULT_PROBE").is_some() {
                println!("probe");
                std::io::stdin().read_line(&mut String::new()).unwrap();
            }
        };
        probe();
        let start = Instant::now();
        let (factory, mapped) = load_timed(&folder);
        let loaded = start.elapsed();
        app.service = unsafe { factory.CreateInstance(None::<&IUnknown>) }.unwrap();
        app.keys = app.service.cast().unwrap();
        let created = start.elapsed();
        app.activate();
        let activated = start.elapsed();
        assert!(app.press_character('k'));
        let ready = start.elapsed();
        probe();
        let after = loaded_modules();
        for (index, name) in modules.iter().enumerate() {
            println!("module {name} {} {}", before[index], after[index]);
        }
        assert_eq!(app.field.composing().as_deref(), Some("k"));
        assert!(app.press(VK_ESCAPE));
        app.deactivate();
        println!(
            "setup_us {} {} {} {}",
            (mapped - start).as_micros(),
            (loaded - (mapped - start)).as_micros(),
            (created - loaded).as_micros(),
            (activated - created).as_micros()
        );
        println!(
            "fresh_us {} {} {} {}",
            loaded.as_micros(),
            (activated - loaded).as_micros(),
            (ready - activated).as_micros(),
            ready.as_micros()
        );
    })
    .join()
    .unwrap();
}

#[test]
#[ignore = "版別DLLで言語バーの表示と切り替えを確認する"]
fn native_mode_button() {
    thread::spawn(|| {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let factory = load(&directory());
        let mut app = editor(&factory);
        crate::mode::check_mode_icon(&mut app);
        crate::mode::check_taskbar_updates(&mut app);
        crate::mode::check_mode_click(&mut app);
        crate::mode::check_mode_removal(&mut app);
        app.deactivate();
    })
    .join()
    .unwrap();
}

#[test]
#[ignore = "モデル停止中の試用版で実行。各文の最初にTSFを有効化し直す"]
fn native_timing() {
    measure_input(true);
}

#[test]
#[ignore = "モデル停止中の試用版で実行。12文の間は同じサービスを使う"]
fn native_continuous() {
    measure_input(false);
}

const TEXTS: [&str; 12] = [
    "kouen",
    "kyouhaiitenkidesu",
    "nihongonyuuryoku",
    "arigatou",
    "tokyonodaigaku",
    "ashitanoyotei",
    "sakuragasaita",
    "gakkouniiku",
    "watashihaneko",
    "henkan",
    "konnichiha",
    "ringo",
];

#[test]
#[ignore = "版別DLLで入力、候補選択、確定を繰り返す"]
fn native_daily() {
    thread::spawn(|| {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let factory = load(&directory());
        let app = editor(&factory);
        for round in 0..=10 {
            for text in TEXTS {
                // 同じ候補を選び続けても、次の周で順位が変わらないようにする。
                app.field.owner.scope.set(if text == "kouen" {
                    ScopeAnswer::Scope(IS_PRIVATE)
                } else {
                    ScopeAnswer::Nothing
                });
                let mut keys = Vec::with_capacity(text.len());
                for c in text.chars() {
                    let start = Instant::now();
                    assert!(app.press_character(c));
                    keys.push(start.elapsed().as_nanos());
                }
                let shown = app.field.composing().unwrap();
                let start = Instant::now();
                assert!(app.press(VK_SPACE));
                let opened = start.elapsed();
                let selected = if text == "kouen" {
                    assert_eq!(app.shown(), "[公園]");
                    let start = Instant::now();
                    assert!(app.press_character('3'));
                    Some(start.elapsed())
                } else {
                    None
                };
                let expected = app.field.composing().unwrap();
                if selected.is_some() {
                    assert_eq!(expected, "講演");
                }
                let start = Instant::now();
                assert!(app.press(VK_RETURN));
                let committed = start.elapsed();
                app.assert_ended(&expected);
                app.field.clear();
                app.settle();
                println!(
                    "daily\t{round}\t{text}\t{shown}\t{expected}\t{keys:?}\t{}\t{}\t{}",
                    opened.as_nanos(),
                    selected.unwrap_or_default().as_nanos(),
                    committed.as_nanos()
                );
            }
        }
        app.deactivate();
    })
    .join()
    .unwrap();
}

#[test]
#[ignore = "常駐モデルが動いている状態で直接確定と候補表示を測る"]
fn native_commit() {
    thread::spawn(|| {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let factory = load(&directory());
        let app = editor(&factory);
        for round in 0..=3 {
            for (text, expected) in [
                ("kyouhaiitenkidesu", "今日はいい天気です"),
                ("nihongonyuuryoku", "日本語入力"),
                ("arigatou", "ありがとう"),
            ] {
                for (delay, key) in [(0, VK_RETURN), (200, VK_RETURN), (200, VK_SPACE)] {
                    app.enter(text);
                    let pause = Instant::now();
                    while pause.elapsed() < std::time::Duration::from_millis(delay) {
                        app.settle();
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                    app.settle();
                    let start = Instant::now();
                    assert!(app.press(key));
                    let elapsed = start.elapsed();
                    if key == VK_SPACE {
                        assert!(app.press(VK_RETURN));
                    }
                    app.assert_ended(expected);
                    app.field.clear();
                    println!(
                        "commit {round} {text} {delay} {} {}",
                        key.0,
                        elapsed.as_nanos()
                    );
                }
            }
        }
        app.deactivate();
    })
    .join()
    .unwrap();
}

fn measure_input(reactivate: bool) {
    thread::spawn(move || {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let folder = directory();
        let load_start = Instant::now();
        let factory = load(&folder);
        println!("load_us {}", load_start.elapsed().as_micros());
        let previous = std::env::var_os("AUN_PREVIOUS_DIR").map(|dir| load(&PathBuf::from(dir)));
        let names = [
            "rust",
            if previous.is_some() {
                "previous"
            } else {
                "worker"
            },
            "dll",
        ];
        let engines = [false, true].map(|worker| {
            let map = |name: &str| {
                let file = std::fs::File::open(folder.join(name)).unwrap();
                // SAFETY: 試験中はパッケージを変更しない。
                unsafe { memmap2::Mmap::map(&file).unwrap() }
            };
            let engine = Converter::new(Dictionary::open(map("aun.dict")).unwrap())
                .with_meanings(Meanings::open(map("meanings.tsv")));
            Box::leak(Box::new(if worker {
                engine.with_blood(&folder)
            } else {
                engine
            }))
        });
        let mut app = editor(&factory);
        app.deactivate();
        let mut expected = Vec::new();
        for round in 0..=6 {
            for index in (0..3).map(|i| (i + round) % 3) {
                let mut first = Vec::new();
                let mut rest = Vec::new();
                let mut init = Vec::new();
                let mut ready = Vec::new();
                for (n, text) in TEXTS.iter().enumerate() {
                    let activation = Instant::now();
                    if reactivate || n == 0 {
                        let dll = match index {
                            1 => previous.as_ref(),
                            2 => Some(&factory),
                            _ => None,
                        };
                        app.service = if let Some(dll) = dll {
                            unsafe { dll.CreateInstance(None::<&IUnknown>) }.unwrap()
                        } else {
                            TextService::new(Some(engines[index]), None, None).into()
                        };
                        app.keys = app.service.cast().unwrap();
                        app.activate();
                        init.push(activation.elapsed());
                    }
                    for (i, c) in text.chars().enumerate() {
                        let start = Instant::now();
                        assert!(app.press_character(c));
                        let t = start.elapsed();
                        if i == 0 {
                            first.push(t);
                            if reactivate || n == 0 {
                                ready.push(activation.elapsed());
                            }
                        } else {
                            rest.push(t)
                        }
                    }
                    let shown = app.field.composing().unwrap();
                    if round == 0 && index == 0 {
                        expected.push(shown);
                    } else {
                        assert_eq!(shown, expected[n], "{} {text}", names[index]);
                    }
                    assert!(app.press(VK_ESCAPE));
                    assert!(app.field.composing().is_none());
                    if index == 1 && previous.is_none() {
                        assert!(engines[1].blood_active())
                    }
                    if reactivate || n + 1 == TEXTS.len() {
                        app.deactivate();
                    }
                }
                for (name, mut times) in [
                    ("init", init),
                    ("ready", ready),
                    ("first", first),
                    ("rest", rest),
                ] {
                    times.sort_unstable();
                    println!(
                        "{round}\t{}\t{name}\t{}\t{}\t{}",
                        names[index],
                        times.len(),
                        times[times.len().div_ceil(2) - 1].as_nanos(),
                        times[(times.len() * 95).div_ceil(100) - 1].as_nanos()
                    );
                }
            }
        }
        app.field.close();
        unsafe { app.manager.Deactivate().unwrap() };
    })
    .join()
    .unwrap();
}

#[test]
#[ignore = "64ビットBlood版の候補ウィンドウとTSFのアプリ描画を確認"]
fn native_popup() {
    thread::spawn(|| {
        enter_desktop();
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap() };
        let factory = load(&directory());
        let app = editor(&factory);
        crate::popup::check_native(&app);
        app.deactivate();
    })
    .join()
    .unwrap();
}
