use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{BITMAP, DeleteObject, GetBitmapBits, GetObjectW, HBITMAP};
use windows::Win32::UI::TextServices::*;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, GetSystemMetrics, ICONINFO, SM_CXSMICON,
};
use windows_core::{Interface, Result, implement};

use crate::app::{App, run};

fn mode_icon(app: &App) -> Option<ITfLangBarItemButton> {
    let items: ITfLangBarItemMgr = app.manager.cast().unwrap();
    let item = unsafe { items.GetItem(&GUID_LBI_INPUTMODE) }.ok()?;
    Some(item.cast().unwrap())
}

fn click(item: &ITfLangBarItemButton, button: TfLBIClick) {
    unsafe { item.OnClick(button, POINT::default(), &RECT::default()) }.unwrap();
}

fn pixels(item: &ITfLangBarItemButton) -> (i32, Vec<u8>) {
    unsafe {
        let icon = item.GetIcon().unwrap();
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).unwrap();
        let mut bitmap = BITMAP::default();
        GetObjectW(
            info.hbmColor.into(),
            mem::size_of::<BITMAP>() as i32,
            Some((&raw mut bitmap).cast()),
        );
        let mut bytes = vec![0; (bitmap.bmWidthBytes * bitmap.bmHeight) as usize];
        GetBitmapBits(info.hbmColor, bytes.len() as i32, bytes.as_mut_ptr().cast());
        let bitmaps: [HBITMAP; 2] = [info.hbmColor, info.hbmMask];
        for bitmap in bitmaps {
            assert!(DeleteObject(bitmap.into()).as_bool());
        }
        DestroyIcon(icon).unwrap();
        (bitmap.bmWidth, bytes)
    }
}

#[test]
fn the_mode_icon_shows_whether_aun_is_on() {
    run(check_mode_icon);
}

pub(crate) fn check_mode_icon(app: &mut App) {
    let item = mode_icon(app).unwrap();
    let text = || unsafe { item.GetText() }.unwrap();
    assert_eq!(text(), "あ");
    let (width, on) = pixels(&item);
    assert_eq!(width, unsafe { GetSystemMetrics(SM_CXSMICON) });
    assert!(on.iter().any(|byte| *byte != 0));
    app.set_open(false);
    assert_eq!(text(), "A");
    assert_ne!(pixels(&item).1, on);
    app.set_open(true);
    assert_eq!(text(), "あ");
    assert_eq!(pixels(&item).1, on);
}

#[implement(ITfLangBarItemSink)]
struct Taskbar(Arc<AtomicUsize>);

impl ITfLangBarItemSink_Impl for Taskbar_Impl {
    fn OnUpdate(&self, _: u32) -> Result<()> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn the_taskbar_is_told_when_aun_turns_off_or_on() {
    run(check_taskbar_updates);
}

pub(crate) fn check_taskbar_updates(app: &mut App) {
    let items: ITfLangBarItemMgr = app.manager.cast().unwrap();
    let updates = Arc::new(AtomicUsize::new(0));
    let taskbar: ITfLangBarItemSink = Taskbar(updates.clone()).into();
    let mut cookie = 0;
    unsafe { items.AdviseItemSink(&taskbar, &mut cookie, &GUID_LBI_INPUTMODE) }.unwrap();
    for (is_open, expected) in [(false, 1), (true, 2)] {
        app.set_open(is_open);
        app.settle();
        assert_eq!(updates.load(Ordering::Relaxed), expected);
    }
    unsafe { items.UnadviseItemSink(cookie) }.unwrap();
}

#[test]
fn a_left_click_on_the_mode_icon_turns_aun_off_and_on() {
    run(check_mode_click);
}

pub(crate) fn check_mode_click(app: &mut App) {
    let item = mode_icon(app).unwrap();
    app.enter("kouen");
    click(&item, TF_LBI_CLK_RIGHT);
    assert!(app.is_open());
    click(&item, TF_LBI_CLK_LEFT);
    assert!(!app.is_open());
    app.assert_ended("公園");
    click(&item, TF_LBI_CLK_LEFT);
    assert!(app.is_open());
}

#[test]
fn the_mode_icon_goes_away_with_aun() {
    run(check_mode_removal);
}

pub(crate) fn check_mode_removal(app: &mut App) {
    app.deactivate();
    assert!(mode_icon(app).is_none());
    app.activate();
    assert!(mode_icon(app).is_some());
}
