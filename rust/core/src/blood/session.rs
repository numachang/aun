use super::{Boundary, CORE_LIMIT, Core};
use crate::{
    CandidatesView, Conversion, Converter, Key, PhraseView, Question, Response, Segment, View,
    convert::closes_empty_brackets,
};
use serde::{Deserialize, Serialize};
use std::mem;

#[derive(Serialize)]
struct Action<'a> {
    key: &'a str,
    context: &'a str,
    answer: &'a [Segment],
}

#[derive(Deserialize, Default)]
struct Display {
    keys: String,
    context: String,
    phrases: Vec<Phrase>,
    focus_keys: String,
    candidates: Vec<String>,
    notes: Vec<String>,
    selected: usize,
    fixed: Vec<Boundary>,
    wait_space: bool,
    typing: bool,
    meaning: Vec<String>,
    completions: Vec<String>,
    commit: String,
    caret_inside: bool,
    pass_key: bool,
    lessons: Vec<crate::Lesson>,
}

#[derive(Deserialize)]
struct Phrase {
    text: String,
    focused: bool,
}

pub(crate) struct Remote {
    core: Core,
    display: Display,
}

impl Remote {
    pub(crate) fn start(converter: &Converter) -> Option<Self> {
        let engine = converter.blood.as_ref()?;
        match engine.start() {
            Ok(core) => Some(Self {
                core,
                display: Display::default(),
            }),
            Err(_) => {
                engine.disable();
                None
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.display.keys.is_empty()
    }

    pub(crate) fn view(&self) -> View<'_> {
        let d = &self.display;
        View {
            keys: &d.keys,
            phrases: d
                .phrases
                .iter()
                .map(|p| PhraseView {
                    text: &p.text,
                    focused: p.focused,
                })
                .collect(),
            candidates: (!d.candidates.is_empty()).then(|| CandidatesView {
                keys: &d.focus_keys,
                texts: d.candidates.iter().map(String::as_str).collect(),
                notes: d.notes.iter().map(String::as_str).collect(),
                selected: d.selected,
                meaning: &d.meaning,
            }),
            completions: d.completions.iter().map(String::as_str).collect(),
        }
    }

    pub(crate) fn text(&self) -> String {
        self.display
            .phrases
            .iter()
            .map(|p| p.text.as_str())
            .collect()
    }

    pub(crate) fn question(&self) -> Option<Question> {
        let d = &self.display;
        d.typing.then(|| Question {
            context: d.context.clone(),
            keys: d.keys.clone(),
            fixed: d.fixed.iter().cloned().map(Into::into).collect(),
        })
    }

    pub(crate) fn waits_for_answer(&self, key: Key) -> bool {
        !self.is_empty()
            && !self.display.phrases.iter().any(|p| p.focused)
            && match key {
                Key::Space => self.display.wait_space,
                Key::Tab => self.display.completions.is_empty(),
                Key::Char(c) => closes_empty_brackets(&self.text(), c),
                Key::ShiftSpace | Key::Up | Key::Down | Key::Left | Key::Enter | Key::Other => true,
                _ => false,
            }
    }

    fn update(&mut self, converter: &Converter, action: Action<'_>) -> Option<()> {
        if !converter.blood_active() {
            return None;
        }
        let engine = converter.blood.as_ref()?;
        let result = self.core.send::<Display>(converter, b"P", &action);
        if let Ok(d) = result
            && (d.candidates.is_empty() || d.selected < d.candidates.len())
            && d.notes.len() == d.candidates.len()
        {
            self.display = d;
            return Some(());
        }
        engine.disable();
        None
    }

    pub(crate) fn notify(&mut self, key: &str) -> bool {
        let action = Action {
            key,
            context: "",
            answer: &[],
        };
        if let Ok(d) = self.core.worker.request(b"P", &action, CORE_LIMIT) {
            self.display = d;
            true
        } else {
            false
        }
    }

    pub(crate) fn answer(&mut self, converter: &Converter, answer: Option<&Conversion>) -> bool {
        let before = self.text();
        let action = Action {
            key: "Answer",
            context: "",
            answer: answer.map_or(&[], |c| c.segments.as_slice()),
        };
        self.update(converter, action).is_some() && self.text() != before
    }

    pub(crate) fn press(
        &mut self,
        converter: &Converter,
        key: Key,
        context: Option<&str>,
    ) -> Option<Response> {
        let name = match key {
            Key::Char(c) => c.to_string(),
            Key::To(form) => format!("{form:?}"),
            other => format!("{other:?}"),
        };
        let context = context.unwrap_or("\0");
        let start = context.char_indices().rev().nth(199).map_or(0, |(i, _)| i);
        self.update(
            converter,
            Action {
                key: &name,
                context: &context[start..],
                answer: &[],
            },
        )?;
        let d = &mut self.display;
        Some(Response {
            commit: (!d.commit.is_empty()).then(|| mem::take(&mut d.commit)),
            caret_inside: d.caret_inside,
            lessons: mem::take(&mut d.lessons),
            pass_key: d.pass_key,
        })
    }
}
