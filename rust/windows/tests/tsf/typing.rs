use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::TextServices::*;
use windows_core::{GUID, Interface};

use crate::app::{App, ScopeAnswer, run, run_without_dictionary};

#[test]
fn typing_shows_underlined_text_with_the_caret_after_it() {
    run(|app| {
        app.field.write("前");
        app.enter("kouende");
        assert_eq!(app.shown(), "前<公園で>");
        assert_eq!(app.field.composing().as_deref(), Some("公園で"));
        assert_eq!(app.field.around_caret(), ("前公園で".into(), "".into()));
    });
}

#[test]
fn enter_commits_japanese_and_the_app_does_not_get_it() {
    run(|app| {
        app.enter("kouen");
        assert!(app.press(VK_RETURN));
        app.assert_ended("公園");
        assert_eq!(app.field.around_caret(), ("公園".into(), "".into()));
        assert!(!app.press(VK_RETURN));
    });
}

#[test]
fn enter_commits_english_and_the_app_does_not_get_it() {
    run(|app| {
        app.enter("git status");
        assert_eq!(app.shown(), "<git status>");
        assert!(app.press(VK_RETURN));
        app.assert_ended("git status");
        assert!(!app.press(VK_RETURN));
    });
}

#[test]
fn a_square_bracket_becomes_a_japanese_quote_unless_it_follows_ascii() {
    run(|app| {
        app.enter("[kouen]");
        assert_eq!(app.shown(), "<「公園」>");
    });
    run(|app| {
        app.field.write("教授は");
        app.enter("[");
        assert_eq!(app.shown(), "教授は<「>");
    });
    run(|app| {
        app.field.write("list");
        assert!(!app.press_character('['));
        assert_eq!(app.shown(), "list");
    });
}

#[test]
fn a_symbol_alone_is_committed_wide_after_japanese_and_left_to_the_app_after_ascii() {
    run(|app| {
        app.enter("kouen");
        app.press(VK_RETURN);
        assert!(app.press_character('?'));
        app.assert_ended("公園？");
        assert_eq!(app.field.around_caret(), ("公園？".into(), String::new()));
    });
    run(|app| {
        app.field.write("OK");
        assert!(!app.press_character('?'));
        app.assert_ended("OK");
    });
    run(|app| {
        app.field.write("公園");
        assert!(!app.press_character('/'));
        app.assert_ended("公園");
    });
}

#[test]
fn the_caret_goes_between_empty_brackets_and_the_next_input_starts_there() {
    for commits_first in [false, true] {
        run(move |app| {
            app.enter("kouen");
            if commits_first {
                app.press(VK_RETURN);
            }
            app.enter("()");
            app.assert_ended("公園（）");
            assert_eq!(app.field.around_caret(), ("公園（".into(), "）".into()));
            app.enter("kouen");
            assert_eq!(app.shown(), "公園（<公園>）");
        });
    }
    run(|app| {
        app.enter("print()");
        assert_eq!(app.shown(), "<print()>");
    });
}

#[test]
fn a_parenthesis_left_to_an_unreadable_app_still_decides_its_closing_one() {
    run(|app| {
        app.field.owner.is_transitory.set(true);
        assert!(!app.press_character('('));
        app.enter("kouen)");
        assert_eq!(app.shown(), "<公園)>");
    });
}

#[test]
fn the_text_before_the_caret_changes_the_homophone() {
    run(|app| {
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
    });
    run(|app| {
        app.field.write("教授の");
        app.enter("kouen");
        assert_eq!(app.shown(), "教授の<講演>");
    });
}

#[test]
fn the_last_commit_stands_in_for_text_the_app_does_not_show() {
    for (is_transitory, expected) in [(true, "<講演>"), (false, "<公園>")] {
        run(move |app| {
            app.field.owner.is_transitory.set(is_transitory);
            app.enter("kyouju");
            app.press(VK_RETURN);
            app.field.clear();
            app.enter("kouen");
            assert_eq!(app.shown(), expected);
        });
    }
}

#[test]
fn typing_replaces_the_selection() {
    run(|app| {
        app.field.write("教授の猫");
        app.field.select_back(1);
        app.enter("kouen");
        assert_eq!(app.shown(), "教授の<講演>");
        app.press(VK_RETURN);
        assert_eq!(app.shown(), "教授の講演");
    });
}

#[test]
fn the_selection_being_replaced_is_not_context() {
    run(|app| {
        app.field.write("教授");
        app.field.select_back(2);
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn the_chosen_phrase_is_marked_and_its_candidate_is_committed() {
    run(|app| {
        app.enter("watashinokouen");
        assert_eq!(app.shown(), "<私の公園>");
        app.press(VK_LEFT);
        assert_eq!(app.shown(), "<私の>[公園]");
        app.press(VK_SPACE);
        app.press(VK_SPACE);
        assert_eq!(app.shown(), "<私の>[講演]");
        assert!(app.press(VK_RETURN));
        assert_eq!(app.shown(), "私の講演");
    });
}

#[test]
fn a_letter_after_choosing_commits_and_starts_the_next_input() {
    run(|app| {
        app.enter("kouen");
        app.press(VK_SPACE);
        app.press(VK_SPACE);
        app.enter("m");
        assert_eq!(app.shown(), "講演<m>");
        assert_eq!(app.field.composing().as_deref(), Some("m"));
        app.enter("ake");
        assert_eq!(app.shown(), "講演<負け>");
        app.press(VK_RETURN);
        assert_eq!(app.shown(), "講演負け");
    });
}

#[test]
fn erasing_every_key_leaves_the_text_as_it_was() {
    run(|app| {
        app.field.write("前");
        app.enter("ko");
        assert!(app.press(VK_BACK));
        assert_eq!(app.shown(), "前<k>");
        assert!(app.press(VK_BACK));
        app.assert_ended("前");
        assert!(!app.press(VK_BACK));

        app.enter("kouen");
        assert!(app.press(VK_ESCAPE));
        app.assert_ended("前");
    });
}

#[test]
fn a_shortcut_commits_the_input_and_goes_to_the_app() {
    run(|app| {
        app.enter("kouen");
        assert!(!app.press_with(VK_S, &[VK_CONTROL]));
        assert_eq!(app.shown(), "公園");
        assert!(!app.press_with(VK_S, &[VK_CONTROL]));
        assert_eq!(app.shown(), "公園");
    });
}

#[test]
fn a_modifier_key_alone_neither_reaches_the_input_nor_ends_it() {
    run(|app| {
        app.enter("kou");
        assert!(!app.press_with(VK_SHIFT, &[VK_SHIFT]));
        assert!(!app.press_with(VK_CONTROL, &[VK_CONTROL]));
        app.enter("en");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn shift_makes_capitals_and_moves_the_end_of_a_phrase() {
    run(|app| {
        app.enter("PR");
        assert_eq!(app.shown(), "<PR>");
        app.enter("wo");
        assert_eq!(app.shown(), "<PRを>");
        app.press(VK_ESCAPE);

        app.enter("kouende");
        assert!(app.press_with(VK_SPACE, &[VK_SHIFT]));
        assert_eq!(app.shown(), "[公園で]");
        assert!(app.press_with(VK_LEFT, &[VK_SHIFT]));
        assert_eq!(app.shown(), "[公園]<で>");
    });
}

#[test]
fn asking_about_a_key_changes_nothing() {
    run(|app| {
        for keys in ["", "kouen"] {
            app.enter(keys);
            let before = (app.shown(), app.field.composing(), app.is_open());
            for key in [
                VK_A,
                VK_SPACE,
                VK_RETURN,
                VK_ESCAPE,
                VK_BACK,
                VK_LEFT,
                VK_F5,
                VK_SHIFT,
                VK_KANJI,
                VK_NONCONVERT,
                VK_CONVERT,
            ] {
                app.test_key(key);
                let after = (app.shown(), app.field.composing(), app.is_open());
                assert_eq!(after, before, "{key:?}");
            }
        }
    });
}

#[test]
fn the_app_can_end_the_input_at_any_time() {
    run(|app| {
        app.field.owner.is_transitory.set(true);
        app.enter("kyouju");
        app.field.terminate_composition();
        app.assert_ended("教授");
        assert!(!app.press(VK_RETURN));
        app.field.clear();
        app.enter("kouen");
        assert_eq!(app.shown(), "<講演>");
    });
}

#[test]
fn the_app_can_end_the_input_while_aun_is_writing_it() {
    run(|app| {
        app.enter("koue");
        let field = app.field.clone();
        let on_update = Box::new(move || field.terminate_composition());
        app.field.owner.on_update.replace(Some(on_update));
        app.press(VK_N);
        assert!(app.field.owner.on_update.borrow().is_none());
        assert_eq!(app.field.composing(), None);
        let ended = app.shown();
        assert!(!ended.contains('<'), "{ended}");
        app.enter("make");
        assert_eq!(app.shown(), format!("{ended}<負け>"));
    });
}

#[test]
fn moving_the_caret_away_ends_the_input_and_the_next_one_starts_there() {
    run(|app| {
        app.field.write("ABC");
        app.enter("kouen");
        app.press(VK_SPACE);
        app.field.caret_to_start();
        app.settle();
        app.assert_ended("ABC公園");
        assert_eq!(app.field.around_caret().0, "");
        app.enter("make");
        assert_eq!(app.shown(), "<負け>ABC公園");
    });
}

#[test]
fn moving_the_caret_within_the_input_keeps_it() {
    run(|app| {
        app.enter("koue");
        app.field.select_back(1);
        app.settle();
        app.enter("n");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn moving_to_another_field_keeps_the_text_and_forgets_it() {
    run(|app| {
        let first = app.field.clone();
        app.enter("kyouju");
        let second = app.new_field();
        second.owner.is_transitory.set(true);
        app.focus(&second);
        app.settle();
        assert_eq!(app.shown_in(&first), "教授");
        assert_eq!(first.composing(), None);
        assert!(!app.press(VK_RETURN));
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn a_key_for_another_field_ends_the_input_even_without_a_focus_change() {
    run(|app| {
        let first = app.field.clone();
        app.enter("kyouju");
        app.field = app.new_field();
        app.enter("kouen");
        assert_eq!(app.shown_in(&first), "教授");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn deactivating_keeps_the_text_and_activating_again_works() {
    run(|app| {
        app.enter("kouen");
        app.deactivate();
        app.assert_ended("公園");
        assert!(!app.press(VK_A));
        app.deactivate();

        app.activate();
        app.enter("make");
        assert_eq!(app.shown(), "公園<負け>");
    });
}

#[test]
fn muhenkan_turns_aun_off_and_henkan_turns_it_on() {
    run(|app| {
        assert!(app.press(VK_CONVERT));
        app.enter("kouen");
        assert!(app.press(VK_CONVERT));
        assert_eq!(app.shown(), "<公園>");
        for _ in 0..2 {
            assert!(app.press(VK_NONCONVERT));
            assert!(!app.is_open());
            app.assert_ended("公園");
            assert!(!app.press(VK_A));
        }
        for _ in 0..2 {
            assert!(app.press(VK_CONVERT));
            assert!(app.is_open());
        }
        app.enter("make");
        assert_eq!(app.shown(), "公園<負け>");
        assert!(app.press(VK_NONCONVERT));
        assert_eq!(app.shown(), "公園負け");
    });
}

#[test]
fn the_hankaku_key_turns_aun_off_and_on() {
    run(|app| {
        assert!(app.is_open());
        app.enter("kouen");
        assert!(app.press(VK_DBE_SBCSCHAR));
        assert!(!app.is_open());
        app.assert_ended("公園");
        assert!(!app.press(VK_A));
        assert!(!app.press(VK_RETURN));

        assert!(app.press(VK_DBE_DBCSCHAR));
        assert!(app.is_open());
        app.enter("make");
        assert_eq!(app.shown(), "公園<負け>");
    });
}

#[test]
fn aun_follows_when_the_app_turns_it_off_and_on() {
    run(|app| {
        app.enter("kouen");
        app.set_open(false);
        app.assert_ended("公園");
        assert!(!app.press(VK_A));
        app.set_open(true);
        app.enter("make");
        assert_eq!(app.shown(), "公園<負け>");
    });
}

#[test]
fn a_field_that_refuses_input_gets_every_key() {
    for id in [
        GUID_COMPARTMENT_KEYBOARD_DISABLED,
        GUID_COMPARTMENT_EMPTYCONTEXT,
    ] {
        run(move |app| {
            app.enter("kouen");
            app.field.set_compartment(&id, 1);
            for key in [VK_A, VK_RETURN, VK_KANJI, VK_NONCONVERT] {
                assert!(!app.press(key), "{key:?}");
                app.assert_ended("公園");
            }
            assert!(app.is_open());
            app.field.set_compartment(&id, 0);
            app.enter("make");
            assert_eq!(app.shown(), "公園<負け>");
        });
    }
}

#[test]
fn a_password_field_gets_every_key() {
    run(|app| {
        for scope in [
            IS_PASSWORD,
            IS_NUMERIC_PASSWORD,
            IS_NUMERIC_PIN,
            IS_ALPHANUMERIC_PIN,
            IS_ALPHANUMERIC_PIN_SET,
        ] {
            app.field.owner.scope.set(ScopeAnswer::Scope(scope));
            for key in [VK_A, VK_1, VK_KANJI, VK_NONCONVERT] {
                assert!(!app.press(key), "{scope:?} {key:?}");
            }
            assert_eq!(app.shown(), "");
            assert!(app.is_open());
        }
        app.field.owner.scope.set(ScopeAnswer::Scope(IS_URL));
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn a_private_or_unknown_field_converts_but_nothing_is_remembered() {
    for (answer, second) in [
        (ScopeAnswer::Nothing, "<講演>"),
        (ScopeAnswer::Refused, "<公園>"),
        (ScopeAnswer::Scope(IS_PRIVATE), "<公園>"),
    ] {
        run(move |app| {
            app.field.owner.is_transitory.set(true);
            app.field.owner.scope.set(answer);
            app.enter("kyouju");
            app.press(VK_RETURN);
            app.field.clear();
            app.enter("kouen");
            assert_eq!(app.shown(), second, "{answer:?}");
        });
    }
}

#[test]
fn a_private_input_is_forgotten_however_it_ends() {
    let ends: [fn(&App); 3] = [
        |app| {
            app.press(VK_RETURN);
        },
        |app| {
            app.press(VK_NONCONVERT);
            app.press(VK_CONVERT);
        },
        |app| app.field.terminate_composition(),
    ];
    for end in ends {
        run(move |app| {
            app.field.owner.is_transitory.set(true);
            app.field.owner.scope.set(ScopeAnswer::Scope(IS_PRIVATE));
            app.enter("kyouju");
            end(app);
            app.settle();
            assert_eq!(app.shown(), "教授");
            app.field.owner.scope.set(ScopeAnswer::Nothing);
            app.field.clear();
            app.enter("kouen");
            assert_eq!(app.shown(), "<公園>");
        });
    }
}

#[test]
fn the_input_ends_when_the_field_becomes_a_password_field() {
    run(|app| {
        app.enter("kyouju");
        app.field.owner.scope.set(ScopeAnswer::Scope(IS_PASSWORD));
        assert!(!app.press(VK_K));
        app.assert_ended("教授");
        assert!(!app.press(VK_RETURN));
    });
}

#[test]
fn a_field_of_an_unreadable_kind_gets_every_key() {
    run(|app| {
        for answer in [
            ScopeAnswer::WrongType,
            ScopeAnswer::NotAScope,
            ScopeAnswer::Unreadable,
            ScopeAnswer::MissingList,
        ] {
            app.field.owner.scope.set(answer);
            assert!(!app.press(VK_A), "{answer:?}");
            assert_eq!(app.shown(), "");
        }
        app.field.owner.scope.set(ScopeAnswer::Nothing);
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn a_key_passes_without_a_trace_when_the_app_refuses_the_edit() {
    run(|app| {
        app.field.owner.is_read_only.set(true);
        assert!(!app.press(VK_K));
        app.field.owner.is_read_only.set(false);
        app.enter("kou");
        app.field.owner.is_read_only.set(true);
        assert!(!app.press(VK_A));
        assert!(!app.press(VK_RETURN));
        app.field.owner.is_read_only.set(false);
        app.enter("en");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn no_input_is_left_behind_wherever_the_app_starts_refusing() {
    for key in [VK_RETURN, VK_ESCAPE] {
        for checks in 0..8 {
            run(move |app| {
                app.enter("kouen");
                app.field.owner.checks_left.set(Some(checks));
                app.press(key);
                app.field.owner.checks_left.set(None);
                app.field.owner.is_read_only.set(false);
                app.press(VK_RETURN);
                assert_eq!(app.field.composing(), None, "{key:?} {checks}");
            });
        }
    }
}

#[test]
fn a_key_goes_to_the_app_when_the_app_refuses_to_show_the_input() {
    run(|app| {
        app.field.owner.refuses_composition.set(true);
        assert!(!app.press(VK_A));
        assert_eq!(app.shown(), "");
        app.field.owner.refuses_composition.set(false);
        app.enter("kouen");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn after_a_panic_the_text_stays_and_every_key_goes_to_the_app() {
    run(|app| {
        app.enter("kouen");
        app.break_converter();
        assert!(!app.press(VK_D));
        app.settle();
        app.assert_ended("公園");
        app.repair_converter();
        for key in [VK_A, VK_RETURN, VK_KANJI, VK_NONCONVERT] {
            assert!(!app.press(key), "{key:?}");
        }
        assert_eq!(app.shown(), "公園");
        app.deactivate();
    });
}

#[test]
fn a_call_from_another_thread_fails_without_ending_the_app() {
    run(|app| {
        app.enter("kou");
        assert!(!app.press_from_another_thread(VK_E));
        app.enter("en");
        assert_eq!(app.shown(), "<公園>");
    });
}

#[test]
fn without_a_dictionary_every_key_goes_to_the_app() {
    run_without_dictionary(|app| {
        for key in [VK_A, VK_RETURN, VK_KANJI, VK_NONCONVERT] {
            assert!(!app.press(key), "{key:?}");
        }
        assert_eq!(app.shown(), "");
    });
}

#[test]
fn the_app_can_list_both_underlines() {
    run(|app| unsafe {
        let provider: ITfDisplayAttributeProvider = app.service.cast().unwrap();
        let infos = provider.EnumDisplayAttributeInfo().unwrap();
        let mut found = [const { None }; 3];
        let mut count = 0;
        infos.Next(&mut found, &mut count).unwrap();
        assert_eq!(count, 2);
        let mut bold = Vec::new();
        for info in found.iter().flatten() {
            let mut attribute = TF_DISPLAYATTRIBUTE::default();
            info.GetAttributeInfo(&mut attribute).unwrap();
            assert_eq!(attribute.lsStyle, TF_LS_SOLID);
            bold.push(attribute.fBoldLine.as_bool());
        }
        assert_eq!(bold, [false, true]);
        assert!(provider.GetDisplayAttributeInfo(&GUID::zeroed()).is_err());
    });
}

#[test]
fn a_key_is_used_once_its_text_is_written() {
    for (typed, key) in [("koue", VK_N), ("kouen", VK_RETURN)] {
        run(move |app| {
            app.enter(typed);
            let field = app.field.clone();
            let close = Box::new(move || field.close());
            app.field.owner.on_update.replace(Some(close));
            assert!(app.press(key), "{key:?}");
            assert!(app.field.owner.on_update.borrow().is_none());
        });
    }
}
