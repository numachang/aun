use std::collections::BTreeSet;
use std::mem;
use std::ops::Range;

use crate::convert::{
    Conversion, Converter, Fixed, Kind, LINE_BREAKS, Segment, closes_empty_brackets, is_bracket,
    spans, wide_symbol,
};
use crate::form::{Form, cases, numerals};
use crate::learned::{Lesson, is_respelled};
use crate::romaji::{kana_ends, keep_last_tsu, read, without_last_kana};
use crate::spelling;
use crate::topic::is_hiragana;

/// 1打鍵ごとに全体を解き直すので、入力を長くしない。
const MAX_KEYS: usize = 300;
/// 一覧の1ページの行数。数字キーは、今のページの行を選ぶ。
pub const CANDIDATES_PER_PAGE: usize = 9;
/// 記号より前に出す変換の数。1ページの残りに記号を出し、入りきらない記号は変換の後に回す。
const CONVERSIONS_BEFORE_SYMBOLS: usize = 3;
const COMMON_SYMBOLS: &[&str] = &[
    "→", "←", "↑", "↓", "⇒", "⇔", "○", "×", "△", "□", "☆", "※", "〒", "♪", "♡", "＋",
];
const MAX_TRANSLATED_WORDS: usize = 3;
const REMEMBERED_CHARS: usize = 200;
const MAX_COMPLETIONS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Space,
    ShiftSpace,
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    ShiftLeft,
    ShiftRight,
    To(Form),
    /// CtrlやAltとの組み合わせを含む、ほかのキー。
    Other,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    /// アプリに書き込む文字列。
    pub commit: Option<String>,
    /// 書き込んだ後、カーソルを最後の1文字の前に置く。
    pub caret_inside: bool,
    /// 確定するまでに使う人が直した語。
    pub lessons: Vec<Lesson>,
    /// 同じキーをアプリにも渡す。
    pub pass_key: bool,
}

const USED: Response = Response {
    commit: None,
    caret_inside: false,
    lessons: Vec::new(),
    pass_key: false,
};
const PASSED: Response = Response {
    commit: None,
    caret_inside: false,
    lessons: Vec::new(),
    pass_key: true,
};

/// 画面に出すもの。入力がなければ空。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct View<'a> {
    pub keys: &'a str,
    pub phrases: Vec<PhraseView<'a>>,
    pub candidates: Option<CandidatesView<'a>>,
    /// 打っている途中の英単語の候補。Tabで選ぶ。
    pub completions: Vec<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PhraseView<'a> {
    pub text: &'a str,
    pub focused: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CandidatesView<'a> {
    /// 選んでいる文節の打鍵。
    pub keys: &'a str,
    pub texts: Vec<&'a str>,
    /// 「半角」や「確信の英訳」のような、それぞれの候補の種類。見分けがつくものは空。
    pub notes: Vec<&'a str>,
    pub selected: usize,
    /// 選んでいる候補の意味。分からなければ空。
    pub meaning: &'a [String],
}

/// 今の入力を、時間のかかる方法で変換し直すための材料。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub context: String,
    pub(crate) keys: String,
    pub(crate) fixed: Vec<Fixed>,
}

impl Question {
    /// 先頭は、今の表示の元になった変換。
    pub fn candidates(&self, converter: &Converter) -> Vec<Conversion> {
        converter
            .candidates_fixed(&self.context, &self.keys, &self.fixed)
            .unwrap_or_default()
    }
}

/// 1つの入力欄の、確定前の入力。
#[derive(Default)]
pub struct Composer {
    #[cfg(feature = "blood")]
    remote: Option<crate::blood::Remote>,
    state: State,
    committed: String,
}

#[derive(Default)]
enum State {
    #[default]
    Empty,
    Typing(Input),
    Choosing(Input, Choice),
}

struct Before {
    context: String,
    is_known_line_start: bool,
}

struct Input {
    keys: String,
    before: Before,
    fixed: Vec<Fixed>,
    /// [`Question`]の答えのうち、辞書の変換と違うところ。続きを打っても残す。
    advice: Vec<Fixed>,
    is_answered: bool,
    phrases: Vec<Phrase>,
    /// 最後の打鍵までの綴りを置き換える英単語。
    completions: Vec<Segment>,
}

struct Phrase {
    keys: Range<usize>,
    words: Vec<Segment>,
    text: String,
}

impl Before {
    fn text(text: String) -> Self {
        Self {
            is_known_line_start: text.chars().next_back().is_none_or(is_line_break),
            context: recent(text),
        }
    }

    fn remembered(committed: &str) -> Self {
        Self {
            context: committed.to_owned(),
            is_known_line_start: false,
        }
    }
}

fn is_line_break(c: char) -> bool {
    LINE_BREAKS.contains(&c)
}

impl Phrase {
    fn is_selectable(&self) -> bool {
        self.words.iter().any(|word| {
            !matches!(word.kind, Kind::Space | Kind::Symbol)
                || word.keys.starts_with(|key: char| key.is_ascii_digit())
        })
    }
}

struct Choice {
    focus: usize,
    list: Option<List>,
    /// 選び始める前の固定。Escで戻す。
    restore: Vec<Fixed>,
}

struct List {
    candidates: Vec<Candidate>,
    selected: usize,
    /// Tabで開いた、英単語の候補。続けてTabを押すと、次を選ぶ。
    is_completion: bool,
}

struct Candidate {
    words: Vec<Segment>,
    text: String,
    note: String,
    meaning: Vec<String>,
}

impl Composer {
    pub fn is_empty(&self) -> bool {
        #[cfg(feature = "blood")]
        if let Some(remote) = &self.remote {
            return remote.is_empty();
        }
        matches!(self.state, State::Empty)
    }

    /// [`press`](Self::press)に渡すキーか。状態は変えない。
    /// アプリに渡す括弧も、閉じる側の幅を合わせるために覚えるので、`press`で見る。
    pub fn accepts(&self, key: Key) -> bool {
        !self.is_empty()
            || matches!(key, Key::Char(c) if starts_input(c) || stands_alone(c) || is_bracket(c))
    }

    /// `context`は、カーソルの直前にある文章。入力がないところから始めるときにだけ呼ぶ。
    /// アプリから取れなければ`None`を返すと、直近の確定文を使う。
    pub fn press(
        &mut self,
        converter: &Converter,
        context: impl FnOnce() -> Option<String>,
        key: Key,
    ) -> Response {
        #[cfg(feature = "blood")]
        if self.remote.is_some() || (matches!(self.state, State::Empty) && converter.blood_active())
        {
            let before = self.is_empty().then(context).flatten();
            if self.remote.is_none() {
                self.remote = crate::blood::Remote::start(converter);
            }
            if let Some(remote) = &mut self.remote {
                if let Some(response) = remote.press(converter, key, before.as_deref()) {
                    return response;
                }
                // 前回の表示が残っているときは、消さずに確定して入力先にキーを返す。
                let text = remote.text();
                self.remote = None;
                if !text.is_empty() {
                    return commit(text, vec![], !matches!(key, Key::Enter));
                }
            }
            return self.press_local(converter, || before, key);
        }
        self.press_local(converter, context, key)
    }

    fn press_local(
        &mut self,
        converter: &Converter,
        context: impl FnOnce() -> Option<String>,
        key: Key,
    ) -> Response {
        let (state, response) = match mem::take(&mut self.state) {
            State::Empty => {
                let before =
                    || context().map_or_else(|| Before::remembered(&self.committed), Before::text);
                start(converter, before, key)
            }
            State::Typing(input) => typing(converter, input, key),
            State::Choosing(input, choice) => choosing(converter, input, choice, key),
        };
        self.state = state;
        if let State::Typing(input) = &mut self.state {
            input.complete(converter);
        }
        if let Some(text) = &response.commit {
            self.remember(text);
        }
        if let Key::Char(bracket) = key
            && is_bracket(bracket)
            && response.pass_key
        {
            self.remember(bracket.encode_utf8(&mut [0; 4]));
        }
        response
    }

    pub fn view(&self) -> View<'_> {
        #[cfg(feature = "blood")]
        if let Some(remote) = &self.remote {
            return remote.view();
        }
        let (input, choice) = match &self.state {
            State::Empty => return View::default(),
            State::Typing(input) => (input, None),
            State::Choosing(input, choice) => (input, Some(choice)),
        };
        let phrases = input.phrases.iter().enumerate();
        View {
            keys: &input.keys,
            phrases: phrases
                .map(|(at, phrase)| PhraseView {
                    text: &phrase.text,
                    focused: choice.is_some_and(|choice| choice.focus == at),
                })
                .collect(),
            candidates: choice
                .and_then(|choice| Some((choice, choice.list.as_ref()?)))
                .map(|(choice, list)| CandidatesView {
                    keys: &input.keys[input.phrases[choice.focus].keys.clone()],
                    texts: list.candidates.iter().map(|c| c.text.as_str()).collect(),
                    notes: list.candidates.iter().map(|c| c.note.as_str()).collect(),
                    selected: list.selected,
                    meaning: &list.candidates[list.selected].meaning,
                }),
            completions: match choice {
                Some(_) => Vec::new(),
                None => (input.completions.iter())
                    .map(|word| word.surface.as_str())
                    .collect(),
            },
        }
    }

    /// 打っている途中で、まだ答えをもらっていない入力。
    pub fn question(&self) -> Option<Question> {
        #[cfg(feature = "blood")]
        if let Some(remote) = &self.remote {
            return remote.question();
        }
        match &self.state {
            State::Typing(input) if !input.is_answered => Some(Question {
                context: input.before.context.clone(),
                keys: input.keys.clone(),
                fixed: input.fixed.clone(),
            }),
            _ => None,
        }
    }

    /// `question`への答え。`None`なら、辞書の変換のままにする。
    /// 入力が変わっていなければ使い、表示が変われば`true`を返す。
    pub fn answer(
        &mut self,
        converter: &Converter,
        question: &Question,
        answer: Option<&Conversion>,
    ) -> bool {
        if self.question().as_ref() != Some(question) {
            return false;
        }
        #[cfg(feature = "blood")]
        if let Some(remote) = &mut self.remote {
            return remote.answer(converter, answer);
        }
        let State::Typing(input) = &mut self.state else {
            return false;
        };
        let shown = input.text();
        input.advise(converter, answer);
        input.text() != shown
    }

    /// 表示を見て決めるキーか。答えを待ってから渡すと、速く打っても同じ結果になる。
    pub fn waits_for_answer(&self, key: Key) -> bool {
        #[cfg(feature = "blood")]
        if let Some(remote) = &self.remote {
            return remote.waits_for_answer(key);
        }
        match (&self.state, key) {
            (State::Typing(input), Key::Space) => !input.takes_space(),
            (State::Typing(input), Key::Tab) => input.completions.is_empty(),
            (State::Typing(input), Key::Char(c)) => closes_empty_brackets(&input.text(), c),
            (
                State::Typing(_),
                Key::ShiftSpace | Key::Up | Key::Down | Key::Left | Key::Enter | Key::Other,
            ) => true,
            _ => false,
        }
    }

    /// アプリが入力を打ち切った。表示していた文字は確定したことになる。
    pub fn terminated(&mut self) {
        #[cfg(feature = "blood")]
        if let Some(remote) = &mut self.remote {
            if !remote.notify("Terminated") {
                self.remote = None;
            }
            return;
        }
        match mem::take(&mut self.state) {
            State::Empty => {}
            State::Typing(input) | State::Choosing(input, _) => self.remember(&input.text()),
        }
    }

    /// 確定した文を忘れる。入力の途中のものは残す。
    pub fn forget(&mut self) {
        #[cfg(feature = "blood")]
        if let Some(remote) = &mut self.remote
            && !remote.notify("Forget")
        {
            self.remote = None;
        }
        self.committed.clear();
    }

    fn remember(&mut self, text: &str) {
        self.committed.push_str(text);
        self.committed = recent(mem::take(&mut self.committed));
    }
}

fn start(converter: &Converter, before: impl FnOnce() -> Before, key: Key) -> (State, Response) {
    let Key::Char(key) = key else {
        return (State::Empty, PASSED);
    };
    let input = (starts_input(key) || stands_alone(key))
        .then(|| first_input(converter, before, key))
        .flatten();
    let Some(input) = input else {
        return (State::Empty, PASSED);
    };
    if closes_empty_brackets(&input.before.context, key) {
        return (State::Empty, input.commit_around_caret(converter));
    }
    if stands_alone(key) {
        return (State::Empty, input.commit(converter, false));
    }
    (State::Typing(input), USED)
}

/// `key`で始まる入力。アプリに渡すキーなら`None`。
fn first_input(converter: &Converter, before: impl FnOnce() -> Before, key: char) -> Option<Input> {
    let input = Input::new(converter, before(), key);
    // 半角の記号はアプリに渡し、閉じ括弧の補完などを妨げない。
    let passes = wide_symbol(key).is_some() && input.text().is_ascii();
    (!passes).then_some(input)
}

fn typing(converter: &Converter, mut input: Input, key: Key) -> (State, Response) {
    match key {
        Key::Char(c @ ' '..='~') => return append(converter, input, c),
        Key::Space if input.takes_space() => return append(converter, input, ' '),
        Key::Space | Key::ShiftSpace | Key::Up | Key::Down => {
            input.solve_as_is(converter);
            let mut choice = Choice::new(&input, input.next_focus(None));
            choice.step(converter, &mut input, Direction::Next);
            return (State::Choosing(input, choice), USED);
        }
        Key::Tab if !input.completions.is_empty() => {
            let choice = Choice::of_completions(converter, &mut input);
            return (State::Choosing(input, choice), USED);
        }
        Key::Left => {
            let choice = Choice::new(&input, input.previous_focus(input.phrases.len()));
            return (State::Choosing(input, choice), USED);
        }
        Key::To(form) => {
            let all = 0..input.keys.len();
            let words = input.words_in(converter, &all, form);
            input.fix(converter, all, Some(words));
        }
        Key::Backspace => {
            if !input.erase(converter) {
                return (State::Empty, USED);
            }
        }
        Key::Escape if !input.fixed.is_empty() => {
            input.fixed.clear();
            input.solve(converter);
        }
        Key::Escape => return (State::Empty, USED),
        Key::Enter => return (State::Empty, input.commit(converter, false)),
        Key::Char(_) | Key::Tab | Key::Other => {
            return (State::Empty, input.commit(converter, true));
        }
        Key::Right | Key::ShiftLeft | Key::ShiftRight | Key::Delete => {}
    }
    (State::Typing(input), USED)
}

fn choosing(
    converter: &Converter,
    mut input: Input,
    mut choice: Choice,
    key: Key,
) -> (State, Response) {
    match key {
        Key::Space | Key::Down => choice.step(converter, &mut input, Direction::Next),
        Key::ShiftSpace | Key::Up => choice.step(converter, &mut input, Direction::Previous),
        Key::Tab if choice.list.as_ref().is_some_and(|list| list.is_completion) => {
            choice.step(converter, &mut input, Direction::Next);
        }
        Key::Left => choice.focus_on(input.previous_focus(choice.focus)),
        Key::Right => choice.focus_on(input.next_focus(Some(choice.focus))),
        Key::ShiftLeft => {
            let end = input.shorter_end(choice.focus);
            choice.focus_on(input.resize(converter, choice.focus, end));
        }
        Key::ShiftRight => {
            let end = input.longer_end(choice.focus);
            choice.focus_on(input.resize(converter, choice.focus, end));
        }
        Key::To(form) => {
            let phrase = &input.phrases[choice.focus];
            let words = input.words_in(converter, &phrase.keys, form);
            if words != phrase.words {
                choice.focus_on(input.rewrite(converter, choice.focus, words));
            }
        }
        Key::Enter => return (State::Empty, input.commit(converter, false)),
        Key::Escape => {
            input.fixed = choice.restore;
            input.solve(converter);
            return (State::Typing(input), USED);
        }
        Key::Backspace => return (State::Typing(input), USED),
        Key::Char(c) => {
            let Some(at) = choice.numbered(c) else {
                return commit_and_start(converter, input, c);
            };
            choice.select(converter, &mut input, at);
        }
        Key::Tab | Key::Other => return (State::Empty, input.commit(converter, true)),
        Key::Delete => {}
    }
    (State::Choosing(input, choice), USED)
}

fn append(converter: &Converter, mut input: Input, key: char) -> (State, Response) {
    if input.keys.len() >= MAX_KEYS {
        return commit_and_start(converter, input, key);
    }
    let closes = closes_empty_brackets(&input.text(), key);
    input.keys.push(key);
    input.solve(converter);
    // 閉じたことで`made()`のような英語に変わったら、半角の括弧になる。
    if closes && !input.text().ends_with(key) {
        return (State::Empty, input.commit_around_caret(converter));
    }
    (State::Typing(input), USED)
}

fn commit_and_start(converter: &Converter, input: Input, key: char) -> (State, Response) {
    let text = input.text();
    let lessons = input.lessons(converter);
    // 確定する文字列は、まだアプリに書かれていない。
    let before = || Before::text(input.before.context + &text);
    let continues = starts_input(key) || wide_symbol(key).is_some();
    let next = continues.then(|| first_input(converter, before, key));
    match next.flatten() {
        Some(next) => (State::Typing(next), commit(text, lessons, false)),
        None => (State::Empty, commit(text, lessons, true)),
    }
}

fn commit(text: String, lessons: Vec<Lesson>, pass_key: bool) -> Response {
    Response {
        commit: Some(text),
        caret_inside: false,
        lessons,
        pass_key,
    }
}

fn starts_input(key: char) -> bool {
    key.is_ascii_alphanumeric() || key == '.' || key == ',' || matches!(key, '[' | ']')
}

/// 文章の続きに1つだけ打つ記号。全角になるなら、すぐ確定する。
/// `/`や`:`などは、コマンドやアプリの補完に使うので、いつもアプリに渡す。
fn stands_alone(key: char) -> bool {
    matches!(key, '?' | '!' | '(' | ')')
}

fn recent(mut text: String) -> String {
    if let Some((at, _)) = text.char_indices().rev().nth(REMEMBERED_CHARS - 1) {
        text.drain(..at);
    }
    text
}

#[derive(Clone, Copy)]
enum Direction {
    Next,
    Previous,
}

impl Choice {
    fn new(input: &Input, focus: usize) -> Self {
        Self {
            focus,
            list: None,
            restore: input.fixed.clone(),
        }
    }

    /// 最初の英単語を選ぶ。
    fn of_completions(converter: &Converter, input: &mut Input) -> Self {
        let restore = input.fixed.clone();
        let words = mem::take(&mut input.completions);
        let keys = input.keys.len() - words[0].keys.len()..input.keys.len();
        let focus = input.fix(converter, keys, Some(vec![words[0].clone()]));
        let candidates = words.into_iter().map(|word| Candidate {
            text: word.surface.clone(),
            words: vec![word],
            note: String::new(),
            meaning: Vec::new(),
        });
        Self {
            focus,
            list: Some(List {
                candidates: candidates.collect(),
                selected: 0,
                is_completion: true,
            }),
            restore,
        }
    }

    fn focus_on(&mut self, phrase: usize) {
        self.focus = phrase;
        self.list = None;
    }

    fn step(&mut self, converter: &Converter, input: &mut Input, direction: Direction) {
        let Some(list) = &self.list else {
            self.list = Some(List {
                candidates: input.candidates(converter, self.focus),
                selected: 0,
                is_completion: false,
            });
            return;
        };
        let count = list.candidates.len();
        let step = match direction {
            Direction::Next => 1,
            Direction::Previous => count - 1,
        };
        let at = (list.selected + step) % count;
        self.select(converter, input, at);
    }

    fn numbered(&self, key: char) -> Option<usize> {
        let list = self.list.as_ref()?;
        let row = key.to_digit(10)?.checked_sub(1)? as usize;
        let at = list.selected / CANDIDATES_PER_PAGE * CANDIDATES_PER_PAGE + row;
        (at < list.candidates.len()).then_some(at)
    }

    fn select(&mut self, converter: &Converter, input: &mut Input, at: usize) {
        if let Some(list) = &mut self.list {
            list.selected = at;
            let words = list.candidates[at].words.clone();
            self.focus = input.rewrite(converter, self.focus, words);
        }
    }
}

impl Input {
    fn new(converter: &Converter, before: Before, key: char) -> Self {
        let mut input = Self {
            keys: key.to_string(),
            before,
            fixed: Vec::new(),
            advice: Vec::new(),
            is_answered: false,
            phrases: Vec::new(),
            completions: Vec::new(),
        };
        input.solve(converter);
        input
    }

    /// かな1文字だけの入力は、続きを打つか変換キーを押すまで、ひらがなのままにする。
    fn solve(&mut self, converter: &Converter) {
        self.solve_as_is(converter);
        if self.fixed.is_empty()
            && let [phrase] = &mut self.phrases[..]
            && let [word] = &mut phrase.words[..]
            && word.kind == Kind::Japanese
            && kana_ends(&word.keys, &word.reading).is_some_and(|ends| ends.len() == 1)
        {
            word.surface.clone_from(&word.reading);
            phrase.text.clone_from(&word.reading);
        }
    }

    fn solve_as_is(&mut self, converter: &Converter) {
        self.is_answered = false;
        let words = if self.fixed.is_empty() {
            self.convert_without_fixes(converter)
        } else {
            self.convert(converter, &self.fixed)
        };
        self.phrases = group(words, &self.fixed);
    }

    fn convert_without_fixes(&self, converter: &Converter) -> Vec<Segment> {
        self.first_symbol(converter)
            .map_or_else(|| self.convert(converter, &[]), |symbol| vec![symbol])
    }

    fn convert(&self, converter: &Converter, fixed: &[Fixed]) -> Vec<Segment> {
        let conversion = converter
            .convert_fixed(&self.before.context, &self.keys, fixed)
            .expect("打鍵には、表示できるASCIIしか入れない");
        with_advice(conversion.segments, &self.advice, fixed)
    }

    fn first_symbol(&self, converter: &Converter) -> Option<Segment> {
        if !self.before.is_known_line_start {
            return None;
        }
        let reading = read(&self.keys)?;
        let learned = converter.learned();
        let symbol = learned.first_symbol(&reading)?;
        (converter.symbols(&reading).contains(&symbol)).then(|| Segment {
            keys: self.keys.clone(),
            surface: symbol.to_owned(),
            reading,
            kind: Kind::Japanese,
        })
    }

    fn advise(&mut self, converter: &Converter, answer: Option<&Conversion>) {
        self.advice.clear();
        if let Some(answer) = answer {
            self.advice = differences(&self.convert(converter, &self.fixed), &answer.segments);
        }
        self.solve(converter);
        self.is_answered = true;
    }

    /// 書きかけか打ち間違いの英単語で終わっていれば、単語の候補を探す。
    fn complete(&mut self, converter: &Converter) {
        self.completions.clear();
        let words: Vec<_> = self.words().cloned().collect();
        let has_japanese = words.iter().any(|word| word.kind == Kind::Japanese);
        if !has_japanese && self.keys.contains(' ') {
            // コマンドや英文では、Tabをアプリの補完に使う。
            return;
        }
        let letters = (self.keys.bytes().rev())
            .take_while(u8::is_ascii_alphabetic)
            .count();
        let fixed = self.fixed.last().map_or(0, |fixed| fixed.keys.end);
        let first = fixed.max(self.keys.len() - letters.min(spelling::MAX_LEN));
        for (at, (keys, word)) in spans(&words).enumerate() {
            let typed = &self.keys[keys.start..];
            if keys.start < first || typed.len() < spelling::MIN_LEN {
                continue;
            }
            if !has_english(&words[at..]) {
                return;
            }
            if at + 1 == words.len() && converter.is_english_word(typed) {
                return;
            }
            // 日本語の途中からでは、助詞とつながった打ち間違いに見えるものが多い。
            let allows_typos = word.kind == Kind::English || at == 0;
            let found = converter.spellings(typed, allows_typos).into_iter();
            self.completions = (found.take(MAX_COMPLETIONS))
                .map(|surface| english(typed, surface))
                .collect();
            if !self.completions.is_empty() {
                return;
            }
        }
    }

    fn words(&self) -> impl DoubleEndedIterator<Item = &Segment> + Clone {
        self.phrases.iter().flat_map(|phrase| &phrase.words)
    }

    fn text(&self) -> String {
        self.phrases.iter().map(|p| p.text.as_str()).collect()
    }

    fn commit(&self, converter: &Converter, pass_key: bool) -> Response {
        commit(self.text(), self.lessons(converter), pass_key)
    }

    /// 空の括弧の間に続きを打てるように、確定する。
    fn commit_around_caret(&self, converter: &Converter) -> Response {
        Response {
            caret_inside: true,
            ..self.commit(converter, false)
        }
    }

    fn lessons(&self, converter: &Converter) -> Vec<Lesson> {
        if self.fixed.is_empty() {
            return Vec::new();
        }
        let untouched = self.convert_without_fixes(converter);
        let words: Vec<_> = self.words().cloned().collect();
        let old: Vec<_> = spans(&untouched).collect();
        let new: Vec<_> = spans(&words).collect();
        let is_same = |at: usize| old.contains(&new[at]);
        let is_particle = |at: usize| is_same(at) && words[at].surface.chars().all(is_hiragana);
        let learned = converter.learned();
        let mut lessons = Vec::new();
        for Fixed { keys, .. } in &self.fixed {
            let is_inside =
                |(at, _): &(Range<usize>, _)| keys.start <= at.start && at.end <= keys.end;
            let first = new.iter().position(is_inside);
            let last = new.iter().rposition(is_inside);
            let (Some(first), Some(last)) = (first, last) else {
                continue;
            };
            let mut chosen = first..last + 1;
            if chosen.clone().all(is_same) {
                continue;
            }
            while is_particle(chosen.start) {
                chosen.start += 1;
            }
            while is_particle(chosen.end - 1) {
                chosen.end -= 1;
            }
            if let [word] = &words[chosen.clone()]
                && word.kind == Kind::Japanese
                && converter
                    .symbols(&word.reading)
                    .contains(&word.surface.as_str())
            {
                lessons.push(Lesson::symbol(word));
                continue;
            }
            if words[chosen.clone()].iter().any(is_translation) {
                // 次に打つときは、日本語のほうが多い。
                continue;
            }
            if let [word] = &words[chosen.clone()]
                && let Some(lesson) = Lesson::spelling(word)
            {
                lessons.push(lesson);
                continue;
            }
            let Some(lesson) = Lesson::learn(&self.before.context, &words, &chosen) else {
                continue;
            };
            let keys = new[chosen.start].0.start..new[chosen.end - 1].0.end;
            let replaced =
                (old.iter()).filter(|(at, _)| at.start < keys.end && keys.start < at.end);
            lessons
                .extend(replaced.filter_map(|(_, word)| learned.lesson_to_forget(word, &lesson)));
            lessons.push(lesson);
        }
        lessons
    }

    fn previous_focus(&self, at: usize) -> usize {
        let selectable = |&at: &usize| self.phrases[at].is_selectable();
        (0..at)
            .rfind(selectable)
            .unwrap_or(at.min(self.phrases.len() - 1))
    }

    fn next_focus(&self, at: Option<usize>) -> usize {
        let selectable = |&at: &usize| self.phrases[at].is_selectable();
        (at.map_or(0, |at| at + 1)..self.phrases.len())
            .find(selectable)
            .or(at)
            .unwrap_or(0)
    }

    fn takes_space(&self) -> bool {
        if self.keys.bytes().all(|key| key.is_ascii_digit()) {
            return false;
        }
        let mut words = self.words();
        words
            .clone()
            .next_back()
            .is_some_and(|word| matches!(word.kind, Kind::English | Kind::Space))
            || words.all(|word| word.kind != Kind::Japanese)
    }

    /// 表示の最後のかなか英字を1つ消す。何も残らなければ`false`を返す。
    ///
    /// 消すたびに別の漢字に変わらないように、続きを打つか変換キーを押すまで変換し直さない。
    fn erase(&mut self, converter: &Converter) -> bool {
        let mut words: Vec<_> = self.words().cloned().collect();
        // 打ったまま残したパスなどは、短くなると残す条件から外れることがあるので、変換し直す。
        let is_literal = converter.ends_in_literal(&self.before.context, &self.keys, &self.fixed);
        let last = words.pop().filter(|_| !is_literal);
        let Some(shorter) = last.and_then(|last| without_last(&last)) else {
            let keys = self.keys[..self.keys.len() - 1].to_owned();
            self.replace_keys(keys);
            if !self.keys.is_empty() {
                self.solve(converter);
            }
            return !self.keys.is_empty();
        };
        if !shorter.keys.is_empty() {
            words.push(shorter);
        } else if let Some(last) = words.last_mut()
            && last.kind == Kind::Japanese
        {
            last.keys = keep_last_tsu(&last.keys, &last.reading);
        }
        self.replace_keys(words.iter().map(|word| word.keys.as_str()).collect());
        self.phrases = group(words, &self.fixed);
        self.is_answered = true;
        !self.keys.is_empty()
    }

    /// 打鍵が変わったところの、直した語とモデルの答えは捨てる。
    fn replace_keys(&mut self, keys: String) {
        let pairs = self.keys.bytes().zip(keys.bytes());
        let kept = pairs.take_while(|(old, new)| old == new).count();
        for ranges in [&mut self.fixed, &mut self.advice] {
            ranges.retain(|range| range.keys.end <= kept);
        }
        self.keys = keys;
    }

    fn fix(
        &mut self,
        converter: &Converter,
        keys: Range<usize>,
        words: Option<Vec<Segment>>,
    ) -> usize {
        let start = keys.start;
        self.fixed
            .retain(|fixed| fixed.keys.end <= keys.start || keys.end <= fixed.keys.start);
        let at = self.fixed.partition_point(|fixed| fixed.keys.start < start);
        self.fixed.insert(at, Fixed { keys, words });
        self.solve(converter);
        self.phrases
            .partition_point(|phrase| phrase.keys.start < start)
    }

    fn rewrite(&mut self, converter: &Converter, at: usize, words: Vec<Segment>) -> usize {
        self.fix(converter, self.phrases[at].keys.clone(), Some(words))
    }

    /// 文節を縮めるか伸ばすときの区切り。表示中の読みのかなごとに置き、読めない語では1打鍵ごとに置く。
    fn steps(&self, at: usize) -> Vec<usize> {
        let phrase = &self.phrases[at];
        let mut steps = Vec::new();
        for (at, word) in spans(&phrase.words) {
            let ends = reading_of(word)
                .and_then(|reading| kana_ends(&word.keys, &reading))
                .unwrap_or_else(|| (1..=word.keys.len()).collect());
            let start = phrase.keys.start + at.start;
            steps.extend(ends.into_iter().map(|end| start + end));
        }
        steps
    }

    fn shorter_end(&self, at: usize) -> usize {
        let steps = self.steps(at);
        steps[steps.len().saturating_sub(2)]
    }

    fn longer_end(&self, at: usize) -> usize {
        if at + 1 == self.phrases.len() {
            return self.phrases[at].keys.end;
        }
        self.steps(at + 1)[0]
    }

    fn resize(&mut self, converter: &Converter, at: usize, end: usize) -> usize {
        let keys = self.phrases[at].keys.clone();
        if end == keys.end {
            return at;
        }
        self.fix(converter, keys.start..end, None)
    }

    fn words_in(&self, converter: &Converter, keys: &Range<usize>, form: Form) -> Vec<Segment> {
        if form.is_letters() {
            let surface = form.write(&self.next_case(keys, form));
            return vec![english(&self.keys[keys.clone()], surface)];
        }
        let phrases = (self.phrases.iter()).filter(|phrase| keys.contains(&phrase.keys.start));
        let mut words = Vec::new();
        for word in phrases.flat_map(|phrase| &phrase.words) {
            if word.kind == Kind::English && read(&word.keys).is_none() {
                // F10で1語にまとめた中に、かなで読める語があるかもしれない。
                let conversion = converter.convert_fixed("", &word.keys, &[]);
                let parts = conversion.map_or_else(|_| vec![word.clone()], |all| all.segments);
                words.extend(parts.iter().map(|part| in_kana(part, form)));
            } else {
                words.push(in_kana(word, form));
            }
        }
        words
    }

    /// 同じキーを続けて押したら、次の大文字と小文字の並びにする。全角と半角を替えたら、並びは残す。
    fn next_case(&self, keys: &Range<usize>, form: Form) -> String {
        let cases = cases(&self.keys[keys.clone()]);
        let fixed = self.fixed.iter().find(|fixed| fixed.keys == *keys);
        let shown = match fixed.and_then(|fixed| fixed.words.as_deref()) {
            Some([word]) => &word.surface,
            _ => return cases[0].clone(),
        };
        let shown_as = |form: Form| cases.iter().position(|case| form.write(case) == *shown);
        let next = match shown_as(form) {
            Some(at) => (at + 1) % cases.len(),
            None => [Form::Letters, Form::WideLetters]
                .into_iter()
                .find_map(shown_as)
                .unwrap_or(0),
        };
        cases[next].clone()
    }

    fn kana(&self, at: usize) -> Option<Segment> {
        let phrase = &self.phrases[at];
        let reading: String = phrase.words.iter().map(reading_of).collect::<Option<_>>()?;
        Some(Segment {
            keys: self.keys[phrase.keys.clone()].to_owned(),
            surface: reading.clone(),
            reading,
            kind: Kind::Japanese,
        })
    }

    fn candidates(&self, converter: &Converter, at: usize) -> Vec<Candidate> {
        let phrase = &self.phrases[at];
        let others_as_shown: Vec<_> = self
            .phrases
            .iter()
            .map(|other| Fixed {
                keys: other.keys.clone(),
                words: (other.keys != phrase.keys).then(|| other.words.clone()),
            })
            .collect();
        let conversions = converter
            .candidates_fixed(&self.before.context, &self.keys, &others_as_shown)
            .expect("打鍵には、表示できるASCIIしか入れない");
        let hiragana = self.kana(at);
        let typed = &self.keys[phrase.keys.clone()];
        let typed = english(typed, typed.to_owned());
        let learned = converter.learned();
        let numbers = numerals(&typed.keys).into_iter().map(|surface| Segment {
            surface,
            kind: Kind::Symbol,
            ..typed.clone()
        });
        let symbols: Vec<_> = (hiragana.iter())
            .flat_map(|word| {
                let symbols = converter.symbols(&word.reading).into_iter();
                symbols.map(|symbol| Segment {
                    surface: symbol.to_owned(),
                    ..word.clone()
                })
            })
            .chain(numbers)
            .collect();

        let mut seen = BTreeSet::new();
        let mut unseen = |words: Vec<Segment>| {
            let text: String = words.iter().map(|w| w.surface.as_str()).collect();
            seen.insert(text.clone()).then(|| {
                let meaning = converter.meaning(&words).into_iter();
                Candidate {
                    meaning: meaning.map(str::to_owned).collect(),
                    words,
                    text,
                    note: String::new(),
                }
            })
        };
        let mut candidates: Vec<_> = std::iter::once(phrase.words.clone())
            .chain(
                conversions
                    .into_iter()
                    .map(|conversion| within(&conversion.segments, &phrase.keys)),
            )
            .filter_map(&mut unseen)
            .collect();
        let shows_symbol = symbols.iter().any(|symbol| symbol.surface == phrase.text);
        let mut symbols: Vec<_> = (symbols.into_iter().map(|word| vec![word]))
            .filter_map(&mut unseen)
            .collect();
        let is_chosen = |symbol: &str| {
            let word = hiragana.as_ref();
            word.is_some_and(|word| learned.has_symbol(&word.reading, symbol))
        };
        let front = (symbols.iter().position(|symbol| is_chosen(&symbol.text))).or_else(|| {
            // 「きごう」のように、あらゆる記号を並べる読みでは、始めのほうだけを見る。
            let mut first = symbols.iter().take(CANDIDATES_PER_PAGE);
            first.position(|symbol| COMMON_SYMBOLS.contains(&symbol.text.as_str()))
        });
        let front = front.filter(|_| !shows_symbol);
        if let Some(front) = front {
            candidates.insert(1, symbols.remove(front));
        }
        let before = CONVERSIONS_BEFORE_SYMBOLS + usize::from(front.is_some());
        let at = candidates.len().min(before);
        let later = symbols.split_off(symbols.len().min(CANDIDATES_PER_PAGE - at));
        candidates.splice(at..at, symbols);
        candidates.extend(later);
        let in_form = |form| hiragana.as_ref().map(|word| in_kana(word, form));
        let wide = english(&typed.keys, Form::WideLetters.write(&typed.keys));
        let rewritten = [
            (in_form(Form::Hiragana), ""),
            (in_form(Form::Katakana), ""),
            (Some(typed), "半角"),
            (in_form(Form::HalfKatakana), "半角"),
            (Some(wide), "全角"),
        ];
        let rewritten =
            (rewritten.into_iter()).filter_map(|(word, note)| Some((vec![word?], note.to_owned())));
        let particles = particle_keys(&phrase.words);
        let translated = (candidates.iter())
            .filter_map(|candidate| translate(converter, &candidate.words, particles))
            .take(MAX_TRANSLATED_WORDS)
            .flatten();
        let emoji = hiragana.iter().flat_map(|word| {
            let emoji = converter.emoji(&word.reading).into_iter();
            emoji.map(|emoji| {
                let surface = emoji.to_owned();
                let word = Segment {
                    surface,
                    ..word.clone()
                };
                (vec![word], String::new())
            })
        });
        let last: Vec<_> = (rewritten.chain(translated).chain(emoji))
            .filter_map(|(words, note)| {
                let candidate = unseen(words)?;
                Some(Candidate { note, ..candidate })
            })
            .collect();
        candidates.extend(last);
        candidates
    }
}

fn is_particle(word: &Segment) -> bool {
    word.surface.chars().all(is_hiragana)
}

/// 文節の終わりに付いた、助詞などの打鍵の数。
fn particle_keys(words: &[Segment]) -> usize {
    let content = words.iter().rposition(|word| !is_particle(word));
    content.map_or(0, |at| ends(&words[at + 1..]).last().unwrap_or_default())
}

/// 語を英訳に替えたものと、どの語の英訳かの説明。「確信を」のような文節では、終わりの`particles`打鍵を残す。
fn translate(
    converter: &Converter,
    words: &[Segment],
    particles: usize,
) -> Option<Vec<(Vec<Segment>, String)>> {
    let keys = ends(words).last()?;
    let before_particles = ends(words).position(|end| end + particles == keys);
    let word_ends = [Some(words.len()), before_particles.map(|at| at + 1)];
    word_ends.into_iter().flatten().find_map(|end| {
        let (word, particles) = words.split_at(end);
        let is_translatable = word.iter().all(|part| part.kind == Kind::Japanese);
        if !is_translatable || !particles.iter().all(is_particle) {
            return None;
        }
        let text = |part: fn(&Segment) -> &str| word.iter().map(part).collect::<String>();
        let surface = text(|part| &part.surface);
        let keys = text(|part| &part.keys);
        let reading = text(|part| &part.reading);
        let translations = converter.translations(&surface, &reading);
        let replaced = translations.into_iter().map(|translation| {
            let word = Segment {
                reading: reading.clone(),
                ..english(&keys, translation.to_owned())
            };
            let words = std::iter::once(word).chain(particles.iter().cloned());
            (words.collect(), format!("{surface}の英訳"))
        });
        let replaced: Vec<_> = replaced.collect();
        (!replaced.is_empty()).then_some(replaced)
    })
}

/// 最後のかなか英字を1つ消した語。漢字は読みに、「Visual Studio」のように空白を足した名前と、「⑫」のような数字は打鍵に戻し、カタカナとほかの英字はそのまま残す。打鍵との対応が分からなければ`None`。
fn without_last(word: &Segment) -> Option<Segment> {
    let mut shorter = word.clone();
    if word.kind == Kind::Japanese {
        let (keys, reading) = without_last_kana(&word.keys, &word.reading)?;
        let is_katakana = word.surface == Form::Katakana.write(&word.reading);
        let form = if is_katakana {
            Form::Katakana
        } else {
            Form::Hiragana
        };
        shorter.surface = form.write(reading);
        shorter.reading = reading.to_owned();
        shorter.keys = keys;
    } else {
        shorter.keys.pop();
        if word.kind == Kind::English {
            shorter.reading.clone_from(&shorter.keys);
        } else {
            shorter.reading.pop();
        }
        if word.kind == Kind::English
            && word.surface.chars().count() == word.keys.len()
            && !is_respelled(&word.keys, &word.surface)
        {
            shorter.surface.pop();
        } else {
            shorter.surface.clone_from(&shorter.keys);
        }
    }
    Some(shorter)
}

/// 英字のままの語があるか。「感g」の`g`のように、かなになる途中の打鍵は数えない。
fn has_english(words: &[Segment]) -> bool {
    let is_unfinished_kana = |at: usize| {
        at > 0 && at + 1 == words.len() && words[at].keys.chars().all(spelling::is_consonant)
    };
    (words.iter().enumerate())
        .any(|(at, word)| word.kind == Kind::English && !is_unfinished_kana(at))
}

fn english(keys: &str, surface: String) -> Segment {
    Segment {
        keys: keys.to_owned(),
        reading: keys.to_owned(),
        surface,
        kind: Kind::English,
    }
}

/// 英訳だけは、英語の語でも、元の日本語の読みを持つ。
fn is_translation(word: &Segment) -> bool {
    word.kind == Kind::English && !word.reading.is_ascii()
}

/// 語の読み。日本語でない語は、打鍵をローマ字として読み直す。
fn reading_of(word: &Segment) -> Option<String> {
    match word.kind {
        Kind::Japanese => Some(word.reading.clone()),
        _ => read(&word.keys),
    }
}

fn in_kana(word: &Segment, form: Form) -> Segment {
    let reading = match word.kind {
        Kind::Japanese => Some(word.reading.clone()),
        Kind::English => read(&word.keys),
        Kind::Symbol if word.surface == "ー" => Some(word.surface.clone()),
        _ => None,
    };
    match reading {
        Some(reading) => Segment {
            keys: word.keys.clone(),
            surface: form.write(&reading),
            reading,
            kind: Kind::Japanese,
        },
        None => word.clone(),
    }
}

fn differences(old: &[Segment], new: &[Segment]) -> Vec<Fixed> {
    let old_ends: BTreeSet<_> = ends(old).collect();
    let mut start = 0;
    let mut differences = Vec::new();
    for end in ends(new).filter(|end| old_ends.contains(end)) {
        let keys = start..end;
        let words = within(new, &keys);
        if words != within(old, &keys) {
            differences.push(Fixed {
                keys,
                words: Some(words),
            });
        }
        start = end;
    }
    differences
}

fn ends(words: &[Segment]) -> impl Iterator<Item = usize> {
    spans(words).map(|(at, _)| at.end)
}

/// 区切りが合うところに`advice`を当てる。使う人が直したところには当てない。
fn with_advice(mut words: Vec<Segment>, advice: &[Fixed], fixed: &[Fixed]) -> Vec<Segment> {
    for Fixed { keys, words: new } in advice {
        let overlaps = |fixed: &Fixed| fixed.keys.start < keys.end && keys.start < fixed.keys.end;
        let at = |end: usize| match end {
            0 => Some(0),
            _ => ends(&words).position(|known| known == end).map(|at| at + 1),
        };
        if let (Some(first), Some(last), Some(new)) = (at(keys.start), at(keys.end), new)
            && !fixed.iter().any(overlaps)
        {
            words.splice(first..last, new.iter().cloned());
        }
    }
    words
}

fn within(words: &[Segment], keys: &Range<usize>) -> Vec<Segment> {
    let inside = spans(words).filter(|(at, _)| keys.contains(&at.start));
    inside.map(|(_, word)| word.clone()).collect()
}

fn group(words: Vec<Segment>, fixed: &[Fixed]) -> Vec<Phrase> {
    let mut phrases: Vec<Phrase> = Vec::new();
    let mut start = 0;
    for word in words {
        let end = start + word.keys.len();
        let joins = |previous: &Phrase| match fixed.iter().find(|f| f.keys.contains(&start)) {
            Some(range) => range.keys.start < start,
            None => {
                word.kind == Kind::Japanese
                    && word.surface.chars().all(is_hiragana)
                    && previous.words[0].kind == Kind::Japanese
                    && !fixed.iter().any(|f| f.keys.end == start)
            }
        };
        match phrases.last_mut() {
            Some(phrase) if joins(phrase) => {
                phrase.keys.end = end;
                phrase.text.push_str(&word.surface);
                phrase.words.push(word);
            }
            _ => phrases.push(Phrase {
                keys: start..end,
                text: word.surface.clone(),
                words: vec![word],
            }),
        }
        start = end;
    }
    phrases
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary::Sources;
    use crate::dictionary::tests::{EMPTY, NO_VECTORS, open};

    const WORDS: &str = "こうえん 1 1 3000 公園\nこうえん 1 1 3200 講演\nはなす 1 1 3000 話す\n\
                         まけ 1 1 3000 負け\nわたし 1 1 3000 私\nきょうじゅ 1 1 3000 教授\n\
                         で 1 1 0 で\nの 1 1 0 の\nを 1 1 0 を\nは 1 1 0 は";

    const ENGLISH: &str = "make\ngit\nstatus\nmerge\nPR\ncd";

    const KEYS: [Key; 19] = [
        Key::Space,
        Key::ShiftSpace,
        Key::Enter,
        Key::Tab,
        Key::Escape,
        Key::Backspace,
        Key::Delete,
        Key::Left,
        Key::Right,
        Key::Up,
        Key::Down,
        Key::ShiftLeft,
        Key::ShiftRight,
        Key::To(Form::Hiragana),
        Key::To(Form::Katakana),
        Key::To(Form::HalfKatakana),
        Key::To(Form::WideLetters),
        Key::To(Form::Letters),
        Key::Other,
    ];

    fn converter_with(words: &str, pairs: &str, vectors: &str) -> Converter {
        let english = [(10, ENGLISH.to_owned())];
        let words = words.replace(' ', "\t");
        let sources = Sources {
            words: &words,
            english: &english,
            names: "Snowflake\nVisual Studio\nSlack?",
            pairs,
            ..EMPTY
        };
        Converter::new(open(sources, vectors))
    }

    fn lecture() -> Converter {
        let vectors = "3 3\n教授 1 0 0\n講演 1 0.5 0\n公園 0 1 0\n";
        converter_with(WORDS, "", vectors)
    }

    struct Session {
        converter: Converter,
        composer: Composer,
        context: Option<String>,
    }

    impl Session {
        fn new() -> Self {
            Self::of(WORDS)
        }

        fn of(words: &str) -> Self {
            Self::with(converter_with(words, "", NO_VECTORS))
        }

        fn with_symbols(symbols: &str) -> Self {
            let words = WORDS.replace(' ', "\t");
            let sources = Sources {
                words: &words,
                symbols,
                ..EMPTY
            };
            Self::with(Converter::new(open(sources, NO_VECTORS)))
        }

        fn with(converter: Converter) -> Self {
            Self {
                converter,
                composer: Composer::default(),
                context: Some(String::new()),
            }
        }

        fn press(&mut self, key: Key) -> Response {
            let context = &self.context;
            self.composer
                .press(&self.converter, || context.clone(), key)
        }

        fn enter(mut self, keys: &str) -> Self {
            for key in keys.chars() {
                let key = match key {
                    ' ' => Key::Space,
                    key => Key::Char(key),
                };
                assert_eq!(self.press(key), USED);
            }
            self
        }

        fn then(mut self, keys: &[Key]) -> Self {
            for &key in keys {
                assert_eq!(self.press(key), USED, "{key:?}");
            }
            self
        }

        fn shown(&self) -> String {
            let phrases: Vec<_> = (self.composer.view().phrases.iter())
                .map(|phrase| match phrase.focused {
                    true => format!("[{}]", phrase.text),
                    false => phrase.text.to_owned(),
                })
                .collect();
            phrases.join("|")
        }

        fn phrase_keys(&self) -> Vec<String> {
            let (State::Typing(input) | State::Choosing(input, _)) = &self.composer.state else {
                return Vec::new();
            };
            let keys = input.phrases.iter().map(|p| &input.keys[p.keys.clone()]);
            keys.map(str::to_owned).collect()
        }

        fn list(&self) -> Option<(Vec<String>, usize)> {
            self.composer.view().candidates.map(|list| {
                let texts = list.texts.into_iter().map(str::to_owned).collect();
                (texts, list.selected)
            })
        }

        fn screen(&self) -> (String, Option<(Vec<String>, usize)>) {
            (self.shown(), self.list())
        }
    }

    fn session(keys: &str) -> Session {
        Session::new().enter(keys)
    }

    fn committed(text: &str, pass_key: bool) -> Response {
        commit(text.to_owned(), Vec::new(), pass_key)
    }

    #[test]
    fn a_square_bracket_starts_an_input_only_as_a_japanese_quote() {
        for (context, response, shown) in
            [("", USED, "「"), ("私は", USED, "「"), ("arr", PASSED, "")]
        {
            let mut session = Session::new();
            session.context = Some(context.into());
            assert_eq!(session.press(Key::Char('[')), response, "{context}");
            assert_eq!(session.shown(), shown);
        }
        let mut chosen = session("git").then(&[Key::ShiftSpace]);
        assert_eq!(chosen.press(Key::Char('[')), committed("git", true));
        let mut quote = session("[");
        assert_eq!(quote.press(Key::Enter), committed("「", false));
        assert_eq!(session("[kouen]").shown(), "「|公園|」");
    }

    #[test]
    fn a_symbol_alone_follows_the_committed_text() {
        for (context, key, text) in [
            ("そうですか", '?', "？"),
            ("すごい", '!', "！"),
            ("すごい！", '?', "？"),
            ("明日", '(', "（"),
            ("明日（金曜", ')', "）"),
        ] {
            let mut session = Session::new();
            session.context = Some(context.into());
            assert!(session.composer.accepts(Key::Char(key)), "{context}{key}");
            let response = session.press(Key::Char(key));
            assert_eq!(response, committed(text, false), "{context}{key}");
            assert!(session.composer.is_empty(), "{context}{key}");
        }
        for (context, key) in [
            ("", '?'),
            ("そうですか\n", '?'),
            ("OK", '?'),
            ("print", '('),
            ("明日(金曜", ')'),
            ("はい", '/'),
            ("はい", ':'),
            ("はい", '@'),
        ] {
            let mut session = Session::new();
            session.context = Some(context.into());
            assert_eq!(session.press(Key::Char(key)), PASSED, "{context}{key}");
        }
    }

    #[test]
    fn a_symbol_alone_follows_the_last_commit_when_the_app_shows_no_text() {
        let mut session = session("kouen");
        session.context = None;
        session.press(Key::Enter);
        for (key, text) in [('(', "（"), ('?', "？"), (')', "）")] {
            assert_eq!(session.press(Key::Char(key)), committed(text, false));
        }
    }

    fn committed_around_caret(text: &str) -> Response {
        Response {
            caret_inside: true,
            ..committed(text, false)
        }
    }

    #[test]
    fn closing_empty_wide_brackets_commits_with_the_caret_between_them() {
        for (context, keys, last, text) in [
            ("", "[", ']', "「」"),
            ("教授は", "[", ']', "「」"),
            ("", "kouen(", ')', "公園（）"),
            ("", "kouen{", '}', "公園｛｝"),
            ("「", "", ']', "」"),
            ("公園（", "", ')', "）"),
        ] {
            let mut session = Session::new();
            session.context = Some(context.into());
            let mut session = session.enter(keys);
            assert!(session.composer.accepts(Key::Char(last)));
            let response = session.press(Key::Char(last));
            assert_eq!(response, committed_around_caret(text), "{context}{keys}");
            assert!(session.composer.is_empty());
        }
        for (keys, shown) in [
            ("[kouen]", "「|公園|」"),
            ("kouen(kouen)", "公園|（|公園|）"),
            ("git()", "git|(|)"),
            ("kouen(]", "公園|（|」"),
        ] {
            assert_eq!(session(keys).shown(), shown);
        }
    }

    #[test]
    fn a_correction_is_learned_when_brackets_commit_it() {
        let mut session = session("kouen").then(&[Key::To(Form::Katakana), Key::Char('(')]);
        let response = session.press(Key::Char(')'));
        assert_eq!(response.commit.as_deref(), Some("コウエン（）"));
        assert!(!response.lessons.is_empty() && response.caret_inside);
    }

    #[test]
    fn closing_empty_brackets_waits_for_the_answer() {
        let open = session("kouen(");
        assert!(open.composer.waits_for_answer(Key::Char(')')));
        assert!(!open.composer.waits_for_answer(Key::Char('a')));
        assert!(!session("git(").composer.waits_for_answer(Key::Char(')')));
    }

    #[test]
    fn a_passed_bracket_is_remembered_when_the_app_shows_no_text() {
        let mut session = session("git");
        session.context = None;
        assert_eq!(session.press(Key::Enter), committed("git", false));
        assert_eq!(session.press(Key::Char('[')), PASSED);
        let mut session = session.enter("kouen");
        assert_eq!(session.press(Key::Enter), committed("公園", false));
        assert_eq!(session.press(Key::Char(']')), PASSED);

        for (opening, keys, shown) in [
            ('(', "kouen)", "公園|)"),
            ('{', "kouen}", "公園|}"),
            ('<', "kouen>", "公園|>"),
        ] {
            assert!(session.composer.accepts(Key::Char(opening)), "{opening}");
            assert_eq!(session.press(Key::Char(opening)), PASSED, "{opening}");
            session = session.enter(keys);
            assert_eq!(session.shown(), shown);
            session.press(Key::Enter);
        }
        assert_eq!(session.press(Key::Char('(')), PASSED);
        assert_eq!(session.press(Key::Char(')')), PASSED);
        assert_eq!(session.enter("kouen)").shown(), "公園|）");
    }

    #[test]
    fn a_marker_passed_to_the_app_keeps_the_name_until_it_is_corrected() {
        for marker in ['/', '$'] {
            let mut session = Session::new();
            session.context = Some(marker.to_string());
            assert_eq!(session.press(Key::Char(marker)), PASSED);
            let session = session.enter("make");
            assert_eq!(session.shown(), "make");
            let session = session.then(&[Key::ShiftSpace, Key::Down]);
            assert_eq!(session.shown(), "[負け]");
            let mut session = session.then(&[Key::Escape]);
            assert_eq!(session.shown(), "make");
            assert_eq!(session.press(Key::Space), USED);
            assert_eq!(session.press(Key::Enter), committed("make ", false));
        }
    }

    #[test]
    fn an_address_replaces_the_converted_name_only_while_it_is_complete() {
        let session = session("make@make.co");
        assert_eq!(session.shown(), "負け|@|負け|。|co");
        let session = session.enter("m");
        assert_eq!(session.shown(), "make@make.com");
        let session = session.then(&[Key::Backspace]);
        assert_eq!(session.shown(), "負け|@|負け|。|co");
        let mut session = session.then(&[Key::Backspace; 4]);
        assert_eq!(session.press(Key::Enter), committed("負け@ま", false));

        let mut session = Session::new();
        session.context = Some("tanaka@".to_owned());
        let session = session.enter("make.com");
        assert_eq!(session.shown(), "make.com");
        let session = session.then(&[Key::Backspace]);
        assert_eq!(session.shown(), "負け|。|co");
    }

    #[test]
    fn backspace_after_splitting_a_kept_name_erases_one_kana() {
        let mut session = Session::of("ま 1 1 0 ま\nけ 1 1 0 け");
        session.context = Some("/".to_owned());
        let session = session.enter("make").then(&[
            Key::Left,
            Key::ShiftLeft,
            Key::ShiftLeft,
            Key::Backspace,
        ]);
        assert_eq!(session.shown(), "ま|け");
        assert_eq!(session.then(&[Key::Backspace]).shown(), "ま");
    }

    #[test]
    fn letters_digits_periods_and_commas_start_an_input() {
        for key in ['a', 'Z', '7', '.', ','] {
            let mut session = Session::new();
            assert_eq!(session.press(Key::Char(key)), USED);
            assert!(!session.composer.is_empty(), "{key}");
            assert!(!session.shown().is_empty(), "{key}");
        }
    }

    #[test]
    fn everything_else_goes_to_the_app_while_empty() {
        let symbols = ['/', '@', '(', '-', ' ', 'あ'].map(Key::Char);
        for key in KEYS.into_iter().chain(symbols) {
            let mut session = Session::new();
            assert_eq!(session.press(key), PASSED, "{key:?}");
            assert!(session.composer.is_empty());
            assert_eq!(session.composer.view(), View::default());
        }
    }

    #[test]
    fn accepts_is_false_exactly_when_press_would_leave_the_key_to_the_app() {
        let states: [fn() -> Session; 4] = [
            Session::new,
            || session("kouendehanasu"),
            || session("kouendehanasu").then(&[Key::Space]),
            || session("kouendehanasu").then(&[Key::Left]),
        ];
        let chars = ['a', '1', '.', '/', ' ', 'あ'].map(Key::Char);
        for state in states {
            for key in KEYS.into_iter().chain(chars) {
                let mut session = state();
                let before = session.screen();
                let accepts = session.composer.accepts(key);
                assert_eq!(session.screen(), before, "{key:?}");
                let response = session.press(key);
                let ignored = response == PASSED && session.screen() == before;
                assert_eq!(accepts, !ignored, "{key:?} {before:?}");
            }
        }
    }

    #[test]
    fn typing_converts_all_the_keys_together() {
        let session = session("kouen");
        assert_eq!(session.shown(), "公園");
        assert_eq!(session.list(), None);
        assert_eq!(session.enter("dehanasu").shown(), "公園で|話す");
    }

    #[test]
    fn hiragana_words_join_the_japanese_phrase_before_them() {
        assert_eq!(session("kouendeha").shown(), "公園では");
        assert_eq!(session("PRwomake").shown(), "PR|を|負け");
    }

    #[test]
    fn space_opens_the_candidates_of_japanese() {
        let session = session("kouendehanasu").then(&[Key::Space]);
        assert_eq!(session.shown(), "[公園で]|話す");
        let (texts, selected) = session.list().unwrap();
        assert_eq!((texts[0].as_str(), selected), ("公園で", 0));
    }

    #[test]
    fn space_is_typed_after_english_or_a_space() {
        assert_eq!(session("git ").shown(), "git| ");
        assert_eq!(session("git  ").shown(), "git| | ");
        assert_eq!(session("git status").shown(), "git| |status");
    }

    #[test]
    fn space_is_typed_when_nothing_is_japanese() {
        for keys in [".", "1.", "1.5", "10-20"] {
            let session = session(keys).enter(" ");
            assert_eq!(session.list(), None, "{keys}");
            assert!(session.shown().ends_with("| "), "{}", session.shown());
        }
    }

    #[test]
    fn space_opens_the_candidates_of_a_number() {
        let chosen = session("12").then(&[Key::Space]);
        assert_eq!(chosen.shown(), "[12]");
        let (texts, selected) = chosen.list().unwrap();
        assert_eq!(texts, ["12", "⑫", "１２", "十二", "Ⅻ", "ⅻ", "⑿"]);
        assert_eq!(selected, 0);
        let mut chosen = chosen.then(&[Key::Space]);
        assert_eq!(chosen.press(Key::Enter), committed("⑫", false));
    }

    #[test]
    fn a_number_beside_japanese_offers_the_same_candidates() {
        let chosen = session("kouen1").then(&[Key::Space, Key::Right, Key::Space, Key::Space]);
        assert_eq!(chosen.shown(), "公園|[①]");
    }

    #[test]
    fn backspace_after_choosing_a_number_leaves_the_typed_digits() {
        for (steps, shown) in [(2, "⑫"), (4, "十二")] {
            let chosen = session("12").then(&vec![Key::Space; steps]);
            assert_eq!(chosen.shown(), format!("[{shown}]"));
            let typed = chosen.then(&[Key::Backspace, Key::Backspace]);
            assert_eq!(typed.shown(), "1", "{shown}");
        }
    }

    #[test]
    fn shift_space_up_and_down_open_candidates_even_after_english() {
        for key in [Key::ShiftSpace, Key::Up, Key::Down] {
            let session = session("make").then(&[Key::To(Form::Letters), key]);
            assert_eq!(session.shown(), "[make]", "{key:?}");
            assert_eq!(session.list().unwrap().1, 0, "{key:?}");
            let session = Session::new().enter("git").then(&[key]);
            assert_eq!(session.shown(), "[git]", "{key:?}");
            assert!(session.list().is_some(), "{key:?}");
        }
    }

    #[test]
    fn candidates_offer_hiragana_katakana_and_the_keys() {
        let (texts, _) = session("kouen").then(&[Key::Space]).list().unwrap();
        assert_eq!(texts[..2], ["公園", "講演"]);
        for text in ["こうえん", "コウエン", "kouen"] {
            assert!(texts.iter().any(|t| t == text), "{text} {texts:?}");
        }
        let distinct: BTreeSet<_> = texts.iter().collect();
        assert_eq!(distinct.len(), texts.len(), "{texts:?}");
    }

    #[test]
    fn the_meaning_follows_the_selected_candidate() {
        let entry = |surface: &str, sense: &str| crate::MeaningEntry {
            surface: surface.to_owned(),
            reading: "こうえん".to_owned(),
            is_inflected: false,
            senses: vec![sense.to_owned()],
        };
        let entries = [entry("公園", "広場。"), entry("講演", "話をすること。")];
        let meanings = crate::Meanings::open(crate::Meanings::build(&[], entries));
        let converter = converter_with(WORDS, "", NO_VECTORS).with_meanings(meanings);
        let mut session = Session::with(converter).enter("kouende");
        let mut meanings = Vec::new();
        for _ in 0..2 {
            session = session.then(&[Key::Space]);
            meanings.push(session.composer.view().candidates.unwrap().meaning.to_vec());
        }
        assert_eq!(meanings, [["広場。"], ["話をすること。"]]);
        let session = session.then(&[Key::To(Form::Hiragana), Key::Space]);
        assert!(
            session
                .composer
                .view()
                .candidates
                .unwrap()
                .meaning
                .is_empty()
        );
    }

    #[test]
    fn translations_and_emoji_follow_the_other_candidates() {
        use crate::{MeaningEntry, Meanings};
        let all = |texts: &[&str]| texts.iter().map(|&text| text.to_owned()).collect();
        let entries = || {
            [
                MeaningEntry::translations("公園", "こうえん", all(&["park", "public garden"])),
                MeaningEntry::translations("講演", "こうえん", all(&["lecture"])),
                MeaningEntry::emoji("こうえん", all(&["🏞️"])),
            ]
        };
        let start = |keys| {
            let meanings = Meanings::open(Meanings::build(&[], entries()));
            let converter = converter_with(WORDS, "", NO_VECTORS).with_meanings(meanings);
            Session::with(converter).enter(keys).then(&[Key::Space])
        };
        let last = |session: &Session, count| {
            let view = session.composer.view().candidates.unwrap();
            let rows = view.texts.iter().zip(&view.notes);
            let rows: Vec<_> = rows.map(|(text, note)| format!("{text} {note}")).collect();
            rows[rows.len() - count..].to_vec()
        };

        let session = start("kouen");
        assert_eq!(
            last(&session, 7),
            [
                "コウエン ",
                "ｺｳｴﾝ 半角",
                "ｋｏｕｅｎ 全角",
                "park 公園の英訳",
                "public garden 公園の英訳",
                "lecture 講演の英訳",
                "🏞️ ",
            ]
        );
        for (ups, chosen) in [(1, "🏞️"), (2, "lecture"), (3, "public garden")] {
            let mut session = start("kouen").then(&vec![Key::Up; ups]);
            assert_eq!(session.press(Key::Enter), committed(chosen, false));
        }

        let session = start("kouende");
        assert_eq!(last(&session, 1), ["lectureで 講演の英訳"]);
        let mut session = session.then(&[Key::Up]);
        assert_eq!(session.press(Key::Enter), committed("lectureで", false));
    }

    #[test]
    fn only_the_particles_that_are_shown_stay_after_a_translation() {
        let words =
            "よやく 1 1 0 予約, よ 1 1 100 夜, やく 1 1 100 やく, を 1 1 0 を, を 1 1 100 尾";
        let translation = |surface, reading, english: &str| {
            crate::MeaningEntry::translations(surface, reading, vec![english.to_owned()])
        };
        let entries = [
            translation("予約", "よやく", "booking"),
            translation("夜", "よ", "night"),
        ];
        let meanings = crate::Meanings::open(crate::Meanings::build(&[], entries));
        let words = words.replace(", ", "\n");
        let converter = converter_with(&words, "", NO_VECTORS).with_meanings(meanings);
        let session = Session::with(converter).enter("yoyakuwo");
        let (texts, _) = session.then(&[Key::Space]).list().unwrap();
        for text in ["予約を", "予約尾", "夜やくを", "bookingを"] {
            assert!(texts.iter().any(|known| known == text), "{text} {texts:?}");
        }
        for text in ["booking尾", "nightやくを"] {
            assert!(!texts.iter().any(|known| known == text), "{text} {texts:?}");
        }
    }

    #[test]
    fn choosing_a_translation_or_an_emoji_teaches_nothing() {
        // `merge`は、`meruge`の打ち間違いの直しとしても見つかる。
        let words = format!("{WORDS}\nめるげ 1 1 0 メルゲ");
        for (keys, chosen) in [
            ("kouen", "park"),
            ("kouende", "parkで"),
            ("meruge", "merge"),
            ("kouen", "🏞️"),
        ] {
            let translation = crate::MeaningEntry::translations;
            let park = translation("公園", "こうえん", vec!["park".into()]);
            let merge = translation("メルゲ", "めるげ", vec!["merge".into()]);
            let emoji = crate::MeaningEntry::emoji("こうえん", vec!["🏞️".into()]);
            let meanings = crate::Meanings::build(&[], [park, merge, emoji]);
            let converter = converter_with(&words, "", NO_VECTORS)
                .with_meanings(crate::Meanings::open(meanings));
            let session = Session::with(converter).enter(keys).then(&[Key::Space]);
            let response = session.choose(&format!("[{chosen}]")).press(Key::Enter);
            assert_eq!(response, committed(chosen, false));
        }
    }

    fn answer(session: &mut Session, wanted: &str) -> bool {
        let question = session.composer.question().unwrap();
        let candidates = question.candidates(&session.converter);
        let chosen = candidates.iter().find(|c| c.text().contains(wanted));
        (session.composer).answer(&session.converter, &question, chosen)
    }

    #[test]
    fn an_answer_changes_the_input_and_stays_while_typing_on() {
        let mut typed = session("kouende");
        assert!(answer(&mut typed, "講演"));
        assert_eq!(typed.screen(), ("講演で".to_owned(), None));
        assert_eq!(typed.composer.question(), None);
        let mut typed = typed.enter("hanasu");
        assert_eq!(typed.shown(), "講演で|話す");
        assert!(answer(&mut typed, "公園"));
        assert_eq!(typed.shown(), "公園で|話す");
        assert!(!answer(&mut typed.enter("."), "公園"));
    }

    #[test]
    fn an_answer_that_keeps_the_dictionary_drops_the_one_before() {
        let mut typed = session("kouen");
        assert!(answer(&mut typed, "講演"));
        let mut typed = typed.enter("wo");
        let question = typed.composer.question().unwrap();
        assert!((typed.composer).answer(&typed.converter, &question, None));
        assert_eq!(typed.shown(), "公園を");
    }

    #[test]
    fn an_answer_to_an_older_input_is_ignored() {
        let mut typed = session("kouen");
        let question = typed.composer.question().unwrap();
        let candidates = question.candidates(&typed.converter);
        for key in [Key::Char('d'), Key::Backspace, Key::Space] {
            typed = typed.then(&[key]);
            let changed = (typed.composer).answer(&typed.converter, &question, candidates.get(1));
            assert!(!changed, "{key:?}");
        }
    }

    #[test]
    fn an_answer_gives_way_to_the_user_and_leaves_the_rest() {
        let mut typed = session("kouendekouende");
        assert!(answer(&mut typed, "講演で講演で"));
        let chosen = typed.then(&[Key::Space]);
        assert_eq!(chosen.shown(), "[講演で]|講演で");
        assert_eq!(chosen.list().unwrap().0[0], "講演で");
        let chosen = chosen.then(&[Key::Space]);
        assert_eq!(chosen.shown(), "[公園で]|講演で");
        assert_eq!(chosen.then(&[Key::Escape]).shown(), "講演で|講演で");
        let mut typed = session("kouen");
        assert!(answer(&mut typed, "講演"));
        let typed = typed.then(&[Key::Backspace]).enter("n");
        assert_eq!(typed.shown(), "公園");
    }

    #[test]
    fn keys_that_depend_on_what_is_shown_wait_for_the_answer() {
        let typed = session("kouen");
        for key in [Key::Space, Key::Enter, Key::Down, Key::Other] {
            assert!(typed.composer.waits_for_answer(key), "{key:?}");
        }
        for key in [Key::Char('a'), Key::Backspace, Key::Escape] {
            assert!(!typed.composer.waits_for_answer(key), "{key:?}");
        }
        assert!(!session("git").composer.waits_for_answer(Key::Space));
        assert!(!Session::new().composer.waits_for_answer(Key::Enter));
        let chosen = typed.then(&[Key::Space]);
        assert!(!chosen.composer.waits_for_answer(Key::Enter));
        assert_eq!(chosen.composer.question(), None);
    }

    fn arrows(count: usize) -> (Session, Vec<String>) {
        let arrows: Vec<_> = (0..count).map(|at| format!("矢{at}")).collect();
        let symbols: String = (arrows.iter())
            .map(|arrow| format!("記号\t{arrow}\tやじるし こうえん\n"))
            .collect();
        (Session::with_symbols(&symbols), arrows)
    }

    #[test]
    fn symbols_with_the_same_reading_follow_the_first_conversions() {
        let (session, arrows) = arrows(2);
        let session = session.enter("kouen").then(&[Key::Space]);
        let (texts, _) = session.list().unwrap();
        assert_eq!(texts[..2], ["公園", "講演"]);
        assert_eq!(texts[3..5], arrows[..]);
        let mut session = session.then(&[Key::Char('4')]);
        assert_eq!(session.shown(), "[矢0]");
        let response = session.press(Key::Enter);
        assert_eq!(response.commit.as_deref(), Some("矢0"));
    }

    #[test]
    fn one_common_symbol_comes_second_until_another_is_chosen() {
        let symbols = "\n記号\t▷\tこうえん\t\n記号\t→\tこうえん\t\n記号\t⇢\tこうえん\t";
        let session = Session::with_symbols(symbols);
        let session = session.enter("kouen").then(&[Key::Space]);
        let (texts, _) = session.list().unwrap();
        assert_eq!(texts[..3], ["公園", "→", "講演"]);
        assert_eq!(texts[4..6], ["▷", "⇢"]);

        let session = session.choose("[⇢]").learn().enter("kouen");
        assert_eq!(session.shown(), "公園");
        let session = session.then(&[Key::Space]);
        assert_eq!(session.list().unwrap().0[..3], ["公園", "⇢", "講演"]);
    }

    fn arrow_at(context: Option<&str>, times: usize) -> Session {
        let mut session = Session::with_symbols("\n記号\t⇒\tこうえん\t\n記号\t→\tこうえん\t");
        session.context = Some("前の文。".to_owned());
        for _ in 0..times {
            let open = session.enter("kouen").then(&[Key::Space]);
            session = open.choose("[→]").learn();
        }
        session.context = context.map(str::to_owned);
        session
    }

    #[test]
    fn a_symbol_chosen_twice_comes_first_at_the_start_of_a_line() {
        for (context, times, shown) in [
            (Some(""), 2, "→"),
            (Some("引用した文\n"), 2, "→"),
            (Some("引用した文\r"), 2, "→"),
            (Some(""), 1, "公園"),
            (Some("文の途中の"), 2, "公園"),
            (None, 2, "公園"),
        ] {
            let session = arrow_at(context, times).enter("kouen");
            assert_eq!(session.shown(), shown, "{context:?} {times}");
        }
        let longer = arrow_at(Some(""), 2).enter("kouende");
        assert_eq!(longer.shown(), "公園で");
    }

    #[test]
    fn a_symbol_shown_first_keeps_the_words_next_in_the_list() {
        let open = arrow_at(Some(""), 2).enter("kouen").then(&[Key::Space]);
        assert_eq!(open.shown(), "[→]");
        assert_eq!(open.list().unwrap().0[..3], ["→", "公園", "講演"]);
    }

    #[test]
    fn a_symbol_shown_first_stays_when_the_model_answers() {
        let mut session = arrow_at(Some(""), 2).enter("kouen");
        let question = session.composer.question().unwrap();
        let answer = &question.candidates(&session.converter)[1];
        (session.composer).answer(&session.converter, &question, Some(answer));
        assert_eq!(session.shown(), "→");
    }

    #[test]
    fn choosing_a_word_over_the_symbol_brings_the_word_back() {
        let open = arrow_at(Some(""), 2).enter("kouen").then(&[Key::Space]);
        let session = open.choose("[公園]").learn().enter("kouen");
        assert_eq!(session.shown(), "公園");
    }

    #[test]
    fn accepting_the_symbol_shown_first_teaches_nothing() {
        let mut session = arrow_at(Some(""), 2).enter("kouen");
        assert_eq!(session.press(Key::Enter), committed("→", false));
    }

    #[test]
    fn symbols_beyond_the_first_page_come_after_every_conversion() {
        let (session, arrows) = arrows(20);
        let (texts, _) = (session.enter("kouen").then(&[Key::Space]).list()).unwrap();
        assert_eq!(texts[3..9], arrows[..6]);
        let rest = texts.iter().position(|text| *text == arrows[6]).unwrap();
        assert_eq!(texts[rest..rest + 14], arrows[6..]);
        assert_eq!(texts[rest + 14..], ["コウエン", "ｺｳｴﾝ", "ｋｏｕｅｎ"]);
    }

    #[test]
    fn a_phrase_that_only_contains_the_reading_offers_no_symbols() {
        let (session, arrows) = arrows(2);
        let (texts, _) = (session.enter("kouende").then(&[Key::Space]).list()).unwrap();
        assert!(!texts.iter().any(|text| arrows.contains(text)), "{texts:?}");
    }

    fn one_kana() -> Session {
        let words = "け 1 1 0 家\nけ 1 1 100 け\nけさ 1 1 100 今朝\nきょ 1 1 0 虚\n\
                     と 1 1 0 戸\nけ 1 1 200 毛";
        Session::of(words)
    }

    #[test]
    fn a_single_kana_stays_hiragana_until_more_is_typed() {
        let session = one_kana().enter("ke");
        assert_eq!(session.shown(), "け");
        assert_eq!(one_kana().enter("kyo").shown(), "きょ");
        let session = session.enter("sa");
        assert_eq!(session.shown(), "今朝");
        let session = session.then(&[Key::Backspace]);
        assert_eq!(session.shown(), "け");
        assert_eq!(one_kana().enter("keto").shown(), "家|戸");
        let mut session = one_kana().enter("ke");
        assert_eq!(session.press(Key::Enter), committed("け", false));
    }

    #[test]
    fn space_converts_a_single_kana_at_once() {
        for key in [Key::Space, Key::ShiftSpace, Key::Down, Key::Up] {
            let session = one_kana().enter("ke").then(&[key]);
            assert_eq!(session.shown(), "[家]", "{key:?}");
            let (texts, selected) = session.list().unwrap();
            assert_eq!(
                (&texts[..2], selected),
                (&["家", "け"].map(str::to_owned)[..], 0)
            );
            assert_eq!(session.then(&[Key::Escape]).shown(), "け");
        }
        let mut session = one_kana().enter("ke").then(&[Key::Space, Key::Space]);
        assert_eq!(session.shown(), "[け]");
        assert_eq!(session.press(Key::Enter), committed("け", false));
    }

    #[test]
    fn the_view_has_every_key_of_the_input() {
        let session = session("kouendeha");
        assert_eq!(session.composer.view().keys, "kouendeha");
        let session = session.then(&[Key::Backspace, Key::Space]);
        assert_eq!(session.composer.view().keys, "kouende");
        let session = session.then(&[Key::Escape]).enter("hanasu");
        let session = session.then(&[Key::Space, Key::Right, Key::Space]);
        let view = session.composer.view();
        assert_eq!(view.candidates.unwrap().keys, "hanasu");
    }

    #[test]
    fn candidates_of_keys_without_a_reading_have_no_kana() {
        let (texts, _) = session("PR").then(&[Key::ShiftSpace]).list().unwrap();
        assert_eq!(texts, ["PR", "ＰＲ"]);
    }

    #[test]
    fn stepping_through_candidates_wraps_and_keeps_the_list() {
        let mut session = session("kouen").then(&[Key::Space]);
        let (texts, _) = session.list().unwrap();
        let count = texts.len();
        for (key, selected) in [
            (Key::Space, 1),
            (Key::Down, 2),
            (Key::Up, 1),
            (Key::ShiftSpace, 0),
            (Key::ShiftSpace, count - 1),
            (Key::Space, 0),
        ] {
            session = session.then(&[key]);
            assert_eq!(session.list(), Some((texts.clone(), selected)), "{key:?}");
            assert_eq!(session.shown(), format!("[{}]", texts[selected]), "{key:?}");
        }
    }

    #[test]
    fn choosing_a_candidate_solves_the_other_phrases_again() {
        let words = "はし 1 1 0 橋\nはし 1 1 5000 箸\nとる 1 1 3000 撮る\nとる 1 1 4500 取る";
        let converter = converter_with(words, "箸 取る\t100", NO_VECTORS);
        let session = Session::with(converter).enter("hashitoru");
        assert_eq!(session.shown(), "橋|撮る");
        let session = session.then(&[Key::Space, Key::Space]);
        assert_eq!(session.shown(), "[箸]|取る");
        let session = session.then(&[Key::Escape]);
        assert_eq!(session.shown(), "橋|撮る");
    }

    #[test]
    fn left_chooses_the_last_phrase_without_a_list() {
        let session = session("kouendehanasu").then(&[Key::Left]);
        assert_eq!(session.shown(), "公園で|[話す]");
        assert_eq!(session.list(), None);
        let session = session.then(&[Key::Space]);
        assert_eq!(session.list().unwrap().1, 0);
        assert_eq!(session.shown(), "公園で|[話す]");
    }

    #[test]
    fn left_and_right_move_between_phrases_and_stop_at_the_ends() {
        let session = session("kouendehanasu").then(&[Key::Space, Key::Right]);
        assert_eq!(session.screen(), ("公園で|[話す]".to_owned(), None));
        let session = session.then(&[Key::Right]);
        assert_eq!(session.shown(), "公園で|[話す]");
        let session = session.then(&[Key::Space, Key::Left]);
        assert_eq!(session.screen(), ("[公園で]|話す".to_owned(), None));
        assert_eq!(session.then(&[Key::Left]).shown(), "[公園で]|話す");
    }

    #[test]
    fn keys_with_nothing_to_do_are_still_used() {
        for key in [Key::Right, Key::ShiftLeft, Key::ShiftRight, Key::Delete] {
            let session = session("kouen").then(&[key]);
            assert_eq!(session.screen(), ("公園".to_owned(), None), "{key:?}");
        }
        let session = session("kouen").then(&[Key::Space]);
        let before = session.screen();
        assert_eq!(session.then(&[Key::Delete]).screen(), before);
    }

    #[test]
    fn shift_arrows_move_the_end_of_a_phrase_by_one_kana() {
        let chosen = session("kouendehanasu").then(&[Key::Space, Key::ShiftLeft]);
        assert_eq!(chosen.screen(), ("[公園]|で|話す".to_owned(), None));
        let chosen = chosen.then(&[Key::ShiftRight]);
        assert_eq!(chosen.shown(), "[公園で]|話す");
    }

    #[test]
    fn resizing_drops_the_rewrite_it_overlaps() {
        let typed = session("kouendehanasu").then(&[Key::Left, Key::To(Form::Letters)]);
        assert_eq!(typed.shown(), "公園で|[hanasu]");
        let chosen = typed.then(&[Key::Left, Key::ShiftRight]);
        assert_eq!(chosen.shown(), "[公園では]|nasu");
    }

    #[test]
    fn resizing_does_not_split_a_syllable_that_starts_with_n() {
        let session = session("watashino").then(&[Key::Left]);
        assert_eq!(session.shown(), "[私の]");
        let session = session.then(&[Key::ShiftLeft]);
        assert_eq!(session.shown(), "[私]|の");
        assert_eq!(session.then(&[Key::ShiftRight]).shown(), "[私の]");
    }

    #[test]
    fn keys_that_are_not_kana_resize_one_at_a_time() {
        let session = session("merge").then(&[Key::Left, Key::ShiftLeft]);
        assert!(
            session.shown().starts_with("[merg]|"),
            "{}",
            session.shown()
        );
        assert_eq!(session.then(&[Key::ShiftRight]).shown(), "[merge]");
    }

    #[test]
    fn resizing_never_empties_a_phrase_or_passes_the_end() {
        for key in [Key::ShiftLeft, Key::ShiftRight] {
            let session = session("a").then(&[Key::Left]);
            let before = session.screen();
            assert_eq!(session.then(&[key]).screen(), before, "{key:?}");
        }
    }

    #[test]
    fn function_keys_rewrite_the_whole_input_while_typing() {
        for (form, expected) in [
            (Form::Hiragana, "こうえんではなす"),
            (Form::Katakana, "コウエンデハナス"),
            (Form::HalfKatakana, "ｺｳｴﾝﾃﾞﾊﾅｽ"),
            (Form::WideLetters, "ｋｏｕｅｎｄｅｈａｎａｓｕ"),
            (Form::Letters, "kouendehanasu"),
        ] {
            let typed = session("kouendehanasu").then(&[Key::To(form)]);
            assert_eq!(typed.screen(), (expected.to_owned(), None));
        }
        let typed = session("make").then(&[Key::To(Form::Letters)]).enter("de");
        assert_eq!(typed.shown(), "make|で");
    }

    #[test]
    fn f9_and_f10_change_the_case_each_time() {
        let mut typed = session("make");
        for (form, expected) in [
            (Form::Letters, "make"),
            (Form::Letters, "MAKE"),
            (Form::WideLetters, "ＭＡＫＥ"),
            (Form::WideLetters, "Ｍａｋｅ"),
            (Form::Letters, "Make"),
            (Form::Letters, "make"),
            (Form::Katakana, "マケ"),
            (Form::Letters, "make"),
        ] {
            typed = typed.then(&[Key::To(form)]);
            assert_eq!(typed.shown(), expected);
        }
        let mut chosen = session("kouende").then(&[Key::Space]);
        for expected in ["[kouende]", "[KOUENDE]", "[Kouende]"] {
            chosen = chosen.then(&[Key::To(Form::Letters)]);
            assert_eq!(chosen.shown(), expected);
        }
    }

    #[test]
    fn f6_returns_to_kana_even_past_words_without_a_reading() {
        let keys = [Key::To(Form::Letters), Key::To(Form::Hiragana)];
        let typed = session("PRwomake.").then(&keys);
        assert_eq!(typed.shown(), "PRをまけ。");
    }

    #[test]
    fn escape_undoes_a_function_key_before_it_clears_the_input() {
        let typed = session("make").then(&[Key::To(Form::Letters), Key::Escape]);
        assert_eq!(typed.shown(), "負け");
        assert!(typed.then(&[Key::Escape]).composer.is_empty());
    }

    #[test]
    fn enter_only_commits_letters_made_by_a_function_key() {
        let mut typed = session("make").then(&[Key::To(Form::Letters)]);
        let response = typed.press(Key::Enter);
        assert_eq!(response.commit.as_deref(), Some("make"));
        assert!(!response.pass_key);
    }

    fn learner() -> Session {
        let words = WORDS.replace("3200 講演", "4500 講演");
        Session::of(&words)
    }

    impl Session {
        fn learn(mut self) -> Self {
            let lessons = self.press(Key::Enter).lessons;
            self.converter.learn(lessons);
            self
        }

        fn choose(mut self, shown: &str) -> Self {
            for _ in 0..self.list().map_or(0, |(texts, _)| texts.len()) {
                if self.shown() == shown {
                    return self;
                }
                self = self.then(&[Key::Down]);
            }
            panic!("候補にない: {shown}");
        }

        fn retyped(self, keys: &str) -> (Self, String) {
            let session = self.enter(keys);
            let shown = session.shown();
            (session.then(&[Key::Escape]), shown)
        }
    }

    #[test]
    fn a_corrected_word_wins_in_the_same_place_and_not_everywhere() {
        let session = learner().enter("kouendehanasu");
        assert_eq!(session.shown(), "公園で|話す");
        let session = session.then(&[Key::Space, Key::Down]);
        assert_eq!(session.shown(), "[講演で]|話す");
        let (session, shown) = session.learn().retyped("kouendehanasu");
        assert_eq!(shown, "講演で|話す");
        let (session, shown) = session.retyped("watashihakouen");
        assert_eq!(shown, "私は|公園");
        let (_, shown) = session.retyped("kouen");
        assert_eq!(shown, "公園");
    }

    #[test]
    fn a_correction_favors_a_close_candidate_in_other_places_too() {
        let session = session("kouendehanasu").then(&[Key::Space, Key::Down]);
        let (_, shown) = session.learn().retyped("watashihakouen");
        assert_eq!(shown, "私は|講演");
    }

    #[test]
    fn choosing_a_word_in_several_places_makes_it_win_everywhere() {
        let choose_lecture = |session: Session, keys: &str, shown: &str| {
            let session = session.enter(keys).then(&[Key::Left, Key::Space]);
            session.choose(shown).learn()
        };
        let session = choose_lecture(learner(), "watashihakouen", "私は|[講演]");
        let (session, shown) = session.retyped("kyoujunokouen");
        assert_eq!(shown, "教授の|公園");
        let session = choose_lecture(session, "kyoujunokouen", "教授の|[講演]");
        let (session, shown) = session.retyped("makenokouen");
        assert_eq!(shown, "負けの|講演");
        let session = session.enter("hanasukouen").then(&[Key::Left, Key::Space]);
        let session = session.choose("話す|[公園]").learn();
        assert_eq!(session.retyped("makenokouen").1, "負けの|公園");
    }

    /// `context`の後に`keys`を打つ。
    fn after(mut session: Session, context: &str, keys: &str) -> Session {
        session.context = Some(context.to_owned());
        session.enter(keys)
    }

    #[test]
    fn a_word_is_learned_for_the_word_committed_before_it() {
        let choose = |session, context, shown: &str| {
            let session = after(session, context, "kouen").then(&[Key::Space]);
            session.choose(shown).learn()
        };
        let session = choose(learner(), "教授の", "[講演]");
        let mut session = choose(session, "負けの", "[公園]");
        for (context, keys, expected) in [
            ("教授の", "kouen", "講演"),
            ("昨日の教授の", "kouen", "講演"),
            ("負けの", "kouen", "公園"),
            ("", "kyoujunokouen", "教授の|講演"),
            ("", "makenokouen", "負けの|公園"),
        ] {
            session.context = Some(context.to_owned());
            let shown;
            (session, shown) = session.retyped(keys);
            assert_eq!(shown, expected, "{context}|{keys}");
        }
    }

    #[test]
    fn a_word_learned_within_an_input_returns_after_a_commit() {
        let session = after(learner(), "", "kyoujunokouen").then(&[Key::Left, Key::Space]);
        let session = session.choose("教授の|[講演]").learn();
        assert_eq!(after(session, "教授の", "kouen").shown(), "講演");
    }

    #[test]
    fn a_learned_word_is_the_place_of_the_next_one() {
        let words = "ひる 1 1 100 昼\nに 1 1 100 に\nはし 1 1 100 橋\nはし 1 1 500 箸\n\
                     を 1 1 100 を\nとる 1 1 100 撮る\nとる 1 1 500 取る";
        let choose = |session, context, keys, shown: &str| {
            let session = after(session, context, keys).then(&[Key::Space]);
            session.choose(shown).learn()
        };
        let session = choose(Session::of(words), "昼に", "hashi", "[箸]");
        let session = choose(session, "箸を", "toru", "[取る]");
        let session = choose(session, "川に", "hashi", "[橋]");
        let session = choose(session, "川を", "toru", "[撮る]");
        assert_eq!(
            after(session, "", "hirunihashiwotoru").shown(),
            "昼に|箸を|取る"
        );
    }

    #[test]
    fn a_word_learned_at_the_start_of_a_sentence_is_only_favored_after_a_word() {
        let session = learner().enter("kouen").then(&[Key::Space]);
        let mut session = session.choose("[講演]").learn();
        for (context, expected) in [("", "講演"), ("負けた。", "講演"), ("負けの", "公園")]
        {
            session.context = Some(context.to_owned());
            let shown;
            (session, shown) = session.retyped("kouen");
            assert_eq!(shown, expected, "{context}");
        }
    }

    #[test]
    fn a_chosen_case_is_kept_even_without_japanese() {
        let session = Session::new().enter("snowflake");
        assert_eq!(session.shown(), "snowflake");
        let session = session.then(&[Key::To(Form::Letters); 3]);
        assert_eq!(session.shown(), "Snowflake");
        assert_eq!(session.learn().retyped("snowflake").1, "Snowflake");
    }

    #[test]
    fn the_newest_correction_replaces_the_older_one() {
        let session = learner().enter("kouendehanasu");
        let session = session.then(&[Key::Space, Key::Down]).learn();
        let session = session.enter("kouendehanasu");
        let session = session.then(&[Key::Space]).choose("[公園で]|話す");
        let (_, shown) = session.learn().retyped("kouendehanasu");
        assert_eq!(shown, "公園で|話す");
    }

    #[test]
    fn letters_chosen_over_kana_are_learned_until_kana_is_chosen_again() {
        let session = Session::new().enter("make").then(&[Key::To(Form::Letters)]);
        let session = session.learn().enter("make");
        assert_eq!(session.shown(), "make");
        let session = session.then(&[Key::ShiftSpace]).choose("[負け]");
        let (_, shown) = session.learn().retyped("make");
        assert_eq!(shown, "負け");
    }

    #[test]
    fn a_word_missing_from_the_dictionary_is_learned_as_one_word() {
        let session = session("kemuri").then(&[Key::To(Form::Katakana)]);
        let (_, shown) = session.learn().retyped("watashihakemuri");
        assert_eq!(shown, "私は|ケムリ");
    }

    #[test]
    fn only_what_the_user_changed_is_learned() {
        let lessons = |mut session: Session| session.press(Key::Enter).lessons;
        assert_eq!(lessons(session("kouendehanasu")), []);
        assert_eq!(lessons(session("kouendehanasu").then(&[Key::Space])), []);
        let returned = [Key::Space, Key::Down, Key::Up];
        assert_eq!(lessons(session("kouendehanasu").then(&returned)), []);
        let undone = [Key::Space, Key::Down, Key::Escape];
        assert_eq!(lessons(session("kouendehanasu").then(&undone)), []);

        let mut chosen = session("kouendehanasu").then(&[Key::Space, Key::Down]);
        assert_eq!(chosen.press(Key::Other).lessons.len(), 1);
        let mut chosen = session("kouendehanasu").then(&[Key::Space, Key::Down]);
        assert_eq!(chosen.press(Key::Char('a')).lessons.len(), 1);
    }

    #[test]
    fn a_word_of_one_kana_is_learned_only_in_the_same_place() {
        let words = "へんこう 1 1 100 変更\nもじ 1 1 100 文字\nご 1 1 100 語\nご 1 1 2000 後\n\
                     ごと 1 1 50 ごと\nを 1 1 0 を\nと 1 1 0 と";
        let session = Session::of(words).enter("henkougo");
        assert_eq!(session.shown(), "変更|語");
        let session = session.then(&[Key::Left, Key::Space]);
        let session = session.choose("変更|[後]").learn();
        let (session, shown) = session.retyped("henkougowo");
        assert_eq!(shown, "変更|後を");
        let (session, shown) = session.retyped("henkougoto");
        assert_eq!(shown, "変更ごと");
        let (_, shown) = session.retyped("mojigo");
        assert_eq!(shown, "文字|語");
    }

    #[test]
    fn numbers_one_kana_left_as_kana_and_long_text_are_not_learned() {
        let katakana = &[Key::To(Form::Katakana)];
        let long = "kouen".repeat(5);
        for (keys, changes) in [
            ("12", &[Key::Space, Key::Down][..]),
            ("no", katakana),
            (&long, katakana),
        ] {
            let mut session = session(keys);
            let before = session.shown();
            session = session.then(changes);
            assert_ne!(session.shown(), before, "{keys}");
            assert_eq!(session.press(Key::Enter).lessons, [], "{keys}");
        }
    }

    #[test]
    fn f6_and_f10_rewrite_the_chosen_phrase() {
        let chosen = session("kouendehanasu").then(&[Key::Space, Key::To(Form::Letters)]);
        assert_eq!(chosen.screen(), ("[kouende]|話す".to_owned(), None));
        let chosen = chosen.then(&[Key::To(Form::Hiragana)]);
        assert_eq!(chosen.screen(), ("[こうえんで]|話す".to_owned(), None));
    }

    #[test]
    fn f6_does_nothing_when_the_keys_have_no_reading() {
        assert_eq!(session("PR").then(&[Key::To(Form::Hiragana)]).shown(), "PR");
        let chosen = session("PR").then(&[Key::ShiftSpace]);
        let before = chosen.screen();
        assert_eq!(chosen.then(&[Key::To(Form::Hiragana)]).screen(), before);
    }

    fn erased(words: &str, keys: &str) -> Vec<String> {
        let words = words.replace(", ", "\n");
        let mut session = Session::of(&words).enter(keys);
        let mut shown = vec![session.shown().replace('|', "")];
        while !session.composer.is_empty() {
            session = session.then(&[Key::Backspace]);
            shown.push(session.shown().replace('|', ""));
        }
        shown.pop();
        shown
    }

    #[test]
    fn backspace_erases_one_kana_and_shows_the_rest_of_the_word_as_read() {
        let words = "えいきょう 1 1 100 影響, えいき 1 1 0 鋭気, えい 1 1 0 英, え 1 1 0 絵, \
                     これ 1 1 100 これ, って 1 1 100 って, まっ 1 1 100 待っ, て 1 1 100 て, \
                     たべる 1 1 100 食べる, ぽすたー 1 1 100 ポスター, きょう 1 1 100 今日, は 1 1 0 は";
        for (keys, shown) in [
            ("eikyou", &["影響", "えいきょ", "えい", "え"][..]),
            ("korette", &["これって", "これっ", "これ", "こ"]),
            ("matte", &["待って", "待っ", "ま"]),
            ("taberu", &["食べる", "たべ", "た"]),
            ("posuta-", &["ポスター", "ポスタ", "ポス", "ポ"]),
            (
                "kyouhaeikyou",
                &[
                    "今日は影響",
                    "今日はえいきょ",
                    "今日はえい",
                    "今日はえ",
                    "今日は",
                    "今日",
                    "きょ",
                ],
            ),
            ("merge", &["merge", "merg", "mer", "me", "m"]),
            ("kyouPR", &["今日PR", "今日P", "今日", "きょ"]),
            ("koret", &["これt", "これ", "こ"]),
            ("kyou.", &["今日。", "今日", "きょ"]),
        ] {
            assert_eq!(erased(words, keys), shown, "{keys}");
        }
    }

    #[test]
    fn what_backspace_leaves_is_converted_when_more_is_typed_or_space_is_pressed() {
        let words = "えいきょう 1 1 100 影響\nえい 1 1 100 英\nまっ 1 1 100 待っ\nて 1 1 100 て";
        let typed = |keys| Session::of(words).enter(keys);
        let left = typed("eikyou").then(&[Key::Backspace, Key::Backspace]);
        assert_eq!(left.shown(), "えい");
        assert_eq!(left.composer.question(), None);
        assert_eq!(left.enter("kyou").shown(), "影響");
        let mut left = typed("eikyou").then(&[Key::Backspace, Key::Backspace]);
        assert_eq!(left.press(Key::Enter), committed("えい", false));
        let left = typed("eikyou").then(&[Key::Backspace, Key::Backspace, Key::Space]);
        assert_eq!(left.shown(), "[英]");
        let left = typed("matte").then(&[Key::Backspace]);
        assert_eq!(left.composer.view().keys, "maxtu");
        assert_eq!(left.enter("te").shown(), "待って");
    }

    #[test]
    fn backspace_erases_one_letter_of_a_recased_name() {
        let shown = erased(WORDS, "snowflakede");
        assert_eq!(shown[1..4], ["Snowflake", "Snowflak", "Snowfla"]);
        let shown = erased(WORDS, "visualstudiode");
        assert_eq!(shown[1..4], ["Visual Studio", "visualstudi", "visualstud"]);
    }

    #[test]
    fn a_name_offers_both_spellings() {
        for (keys, spellings) in [
            ("snowflakewo", ["Snowflake", "snowflake"]),
            ("slackwo", ["slack", "Slack"]),
        ] {
            let chosen = session(keys).then(&[Key::Space, Key::Left, Key::Space]);
            assert_eq!(chosen.list().unwrap().0[..2], spellings);
            let mut chosen = chosen.then(&[Key::Space]);
            assert_eq!(chosen.shown(), format!("[{}]|を", spellings[1]));
            let committed = chosen.press(Key::Enter).commit;
            assert_eq!(committed, Some(format!("{}を", spellings[1])));
        }
    }

    #[test]
    fn backspace_on_the_last_character_ends_the_input() {
        let typed = one_kana().enter("ke").then(&[Key::Backspace]);
        assert!(typed.composer.is_empty());
        assert_eq!(typed.composer.view(), View::default());
    }

    #[test]
    fn backspace_drops_a_rewrite_that_lost_a_key() {
        let typed = session("make").then(&[Key::To(Form::Letters), Key::Backspace]);
        assert_eq!(typed.enter("e").shown(), "負け");
        let typed = session("make").then(&[Key::To(Form::Letters)]).enter("de");
        assert_eq!(typed.then(&[Key::Backspace]).shown(), "make");
    }

    #[test]
    fn escape_clears_the_input() {
        let typed = session("kouen").then(&[Key::Escape]);
        assert!(typed.composer.is_empty());
    }

    #[test]
    fn the_first_enter_only_commits_in_any_language() {
        for (keys, text) in [
            ("git status", "git status"),
            ("123", "123"),
            ("kouen", "公園"),
        ] {
            let mut session = session(keys);
            assert_eq!(session.press(Key::Enter), committed(text, false));
            assert!(session.composer.is_empty(), "{keys}");
            assert_eq!(session.press(Key::Enter), PASSED);
        }
    }

    #[test]
    fn enter_while_choosing_only_commits() {
        let mut session = session("git").then(&[Key::ShiftSpace]);
        assert_eq!(session.press(Key::Enter), committed("git", false));
        assert!(session.composer.is_empty());
    }

    #[test]
    fn other_keys_commit_and_go_to_the_app() {
        for key in [Key::Other, Key::Char('あ'), Key::Char('\t')] {
            for keys in [&[][..], &[Key::Space]] {
                let mut session = session("kouen").then(keys);
                assert_eq!(session.press(key), committed("公園", true), "{key:?}");
                assert!(session.composer.is_empty());
            }
        }
    }

    #[test]
    fn escape_while_choosing_returns_to_what_was_typed() {
        let session = session("make").then(&[Key::To(Form::Hiragana), Key::Space, Key::Space]);
        assert_ne!(session.shown(), "[まけ]");
        let session = session.then(&[Key::Escape]);
        assert_eq!(session.screen(), ("まけ".to_owned(), None));
    }

    #[test]
    fn backspace_while_choosing_keeps_the_choice_and_the_keys() {
        let chosen = session("kouen").then(&[Key::Space, Key::Space, Key::Backspace]);
        assert_eq!(chosen.screen(), ("講演".to_owned(), None));
        assert_eq!(chosen.then(&[Key::Backspace]).shown(), "こうえ");
    }

    #[test]
    fn typing_while_choosing_commits_and_starts_an_input() {
        let mut session = session("kouen").then(&[Key::Space]);
        assert_eq!(session.press(Key::Char('d')), committed("公園", false));
        assert_eq!(session.screen(), ("d".to_owned(), None));
    }

    #[test]
    fn a_symbol_while_choosing_commits_and_goes_to_the_app() {
        for (keys, text, symbol) in [("kouen", "公園", '@'), ("git", "git", '/')] {
            let mut session = session(keys).then(&[Key::ShiftSpace]);
            assert_eq!(session.press(Key::Char(symbol)), committed(text, true));
            assert!(session.composer.is_empty());
        }
    }

    #[test]
    fn a_wide_symbol_can_be_turned_back_into_the_typed_key() {
        let typed = session("kouen-");
        assert_eq!(typed.shown(), "公園|ー");
        let mut typed = typed.then(&[Key::To(Form::Letters)]);
        assert_eq!(typed.press(Key::Enter), committed("kouen-", false));
    }

    #[test]
    fn a_long_vowel_mark_takes_the_same_form_as_the_kana_before_it() {
        for (form, expected) in [
            (Form::Hiragana, "こうえんー"),
            (Form::Katakana, "コウエンー"),
            (Form::HalfKatakana, "ｺｳｴﾝｰ"),
        ] {
            let typed = session("kouen-").then(&[Key::To(form)]);
            assert_eq!(typed.shown().replace('|', ""), expected);
            let typed = session("kouen-").then(&[Key::To(Form::Letters), Key::To(form)]);
            assert_eq!(typed.shown().replace('|', ""), expected);
        }
        let typed = session("kouen-").then(&[Key::To(Form::HalfKatakana)]);
        let typed = typed.then(&[Key::Backspace]);
        assert_eq!(typed.shown().replace('|', ""), "ｺｳｴﾝ");
        let typed = session("10-20").then(&[Key::To(Form::HalfKatakana)]);
        assert_eq!(typed.shown().replace('|', ""), "10-20");
    }

    fn writing() -> Session {
        let words = WORDS.replace(' ', "\t") + "\nてぇ\t1\t1\t3000\tてぇ";
        let english = [
            (35, "aesthetic\nstatus\nstatuses".to_owned()),
            (40, "aesthetics\nAesop".to_owned()),
            (50, "aesthete\nreceive\naesthete's".to_owned()),
        ];
        let sources = Sources {
            words: &words,
            english: &english,
            names: "Snowflake\nSnowflake Cortex\nAES",
            ..EMPTY
        };
        Session::with(Converter::new(open(sources, NO_VECTORS)))
    }

    fn completions(keys: &str) -> Vec<String> {
        let session = writing().enter(keys);
        let view = session.composer.view();
        view.completions.into_iter().map(str::to_owned).collect()
    }

    #[test]
    fn an_unfinished_english_word_offers_words_without_changing_the_input() {
        assert_eq!(completions("aes"), [""; 0]);
        assert_eq!(
            completions("aesthe"),
            ["aesthetic", "aesthetics", "aesthete"]
        );
        assert_eq!(writing().enter("aesthe").shown(), "AES|てぇ");
        assert_eq!(completions("konoaesthe"), completions("aesthe"));
        assert_eq!(
            completions("Aesth"),
            ["Aesthetic", "Aesthetics", "Aesthete"]
        );
        assert_eq!(completions("AESTH")[0], "AESTHETIC");
        assert_eq!(completions("snowf"), ["Snowflake", "Snowflake Cortex"]);
    }

    #[test]
    fn a_misspelled_english_word_offers_the_closest_words() {
        for typed in [
            "aestetics",
            "asthetics",
            "aesthteics",
            "aestheticcs",
            "aesthatics",
        ] {
            assert_eq!(completions(typed)[0], "aesthetics", "{typed}");
        }
        assert_eq!(completions("recieve"), ["receive"]);
        assert_eq!(completions("snowflke")[0], "Snowflake");
        assert_eq!(completions("aesteti")[0], "aesthetic");
        assert_eq!(completions("aesthaticcs")[0], "aesthetics");
        assert_eq!(completions("aaxthetics"), [""; 0]);
    }

    #[test]
    fn a_dictionary_without_lowercase_words_offers_nothing() {
        for english in [vec![], vec![(35, "Aesop".to_owned())]] {
            let sources = Sources {
                words: &WORDS.replace(' ', "\t"),
                english: &english,
                ..EMPTY
            };
            let session = Session::with(Converter::new(open(sources, NO_VECTORS)));
            let session = session.enter("qwerty");
            assert_eq!(session.composer.view().completions, [""; 0]);
        }
    }

    #[test]
    fn finished_words_particles_and_commands_offer_nothing() {
        for keys in [
            "status",
            "statusd",
            "statusde",
            "statusdek",
            "kouende",
            "kyoujus",
            "cd aesth",
            "1234",
        ] {
            assert_eq!(completions(keys), [""; 0], "{keys}");
        }
    }

    #[test]
    fn tab_chooses_a_word_and_escape_brings_the_input_back() {
        let mut session = writing().enter("aesthe").then(&[Key::Tab]);
        let words = ["aesthetic", "aesthetics", "aesthete"].map(str::to_owned);
        assert_eq!(
            session.screen(),
            ("[aesthetic]".to_owned(), Some((words.to_vec(), 0)))
        );
        assert_eq!(session.composer.view().completions, [""; 0]);
        for key in [Key::Tab, Key::Down, Key::Space, Key::Char('2')] {
            session = session.then(&[key]);
        }
        assert_eq!(session.shown(), "[aesthetics]");
        session = session.then(&[Key::Escape]);
        assert_eq!(session.shown(), "AES|てぇ");
        assert_eq!(session.composer.view().completions, words);
        let mut chosen = session.then(&[Key::Tab, Key::Tab]);
        assert_eq!(
            chosen.press(Key::Char('n')).commit.as_deref(),
            Some("aesthetics")
        );
        assert_eq!(chosen.shown(), "n");
    }

    #[test]
    fn tab_without_words_to_offer_goes_to_the_app() {
        for keys in ["kouen", "status"] {
            let mut session = writing().enter(keys);
            assert!(session.composer.waits_for_answer(Key::Tab));
            let response = session.press(Key::Tab);
            assert!(response.pass_key && response.commit.is_some(), "{keys}");
        }
        let mut list = writing().enter("kouen").then(&[Key::Space]);
        assert!(list.press(Key::Tab).pass_key);
        assert!(
            !writing()
                .enter("aesthe")
                .composer
                .waits_for_answer(Key::Tab)
        );
    }

    #[test]
    fn a_chosen_spelling_comes_first_next_time_but_never_by_itself() {
        let mut session = writing().enter("aestet").then(&[Key::Tab, Key::Tab]);
        let response = session.press(Key::Enter);
        assert_eq!(response.commit.as_deref(), Some("aesthetics"));
        let line = r#"{"learn":{"word":{"kind":"english","reading":"aestet","surface":"aesthetics"},"sites":[]}}"#;
        assert_eq!(serde_json::to_string(&response.lessons[0]).unwrap(), line);
        assert_eq!(response.lessons.len(), 1);
        let before = writing().enter("aestetics").shown();
        session.converter.learn(response.lessons);
        session = session.enter("aestet");
        assert_eq!(session.composer.view().completions[0], "aesthetics");
        assert_eq!(session.enter("ics").shown(), before);
    }

    #[test]
    fn a_chosen_name_of_two_words_comes_first_next_time() {
        let mut session = writing().enter("snowf").then(&[Key::Tab, Key::Tab]);
        let response = session.press(Key::Enter);
        assert_eq!(response.commit.as_deref(), Some("Snowflake Cortex"));
        session.converter.learn(response.lessons);
        let session = session.enter("snowf");
        let words = session.composer.view().completions;
        assert_eq!(words, ["Snowflake Cortex", "Snowflake"]);
    }

    #[test]
    fn erasing_after_a_chosen_word_goes_back_to_the_typed_letters() {
        let session = writing().enter("recieve").then(&[Key::Tab]);
        assert_eq!(session.shown(), "[receive]");
        let session = session.then(&[Key::Backspace, Key::Backspace]);
        assert_eq!(session.shown(), "reciev");
    }

    #[test]
    fn a_wide_symbol_while_choosing_commits_and_starts_an_input() {
        let mut session = session("kouen").then(&[Key::Space]);
        assert_eq!(session.press(Key::Char('/')), committed("公園", false));
        assert_eq!(session.screen(), ("／".to_owned(), None));
    }

    #[test]
    fn a_full_input_is_committed_before_the_next_key() {
        let full = "1".repeat(MAX_KEYS - 1) + "-";
        for (key, pass_key, next) in [
            (Key::Char('2'), false, "2"),
            (Key::Char('/'), true, ""),
            (Key::Space, true, ""),
        ] {
            let mut session = session(&full);
            assert_eq!(session.press(key), committed(&full, pass_key), "{key:?}");
            assert_eq!(session.shown(), next, "{key:?}");
        }
    }

    #[test]
    fn the_app_text_is_read_only_when_an_input_starts() {
        let converter = lecture();
        let mut composer = Composer::default();
        let mut reads = 0;
        let keys = "kouen".chars().map(Key::Char).chain([Key::Space]);
        for key in keys.chain([Key::Enter, Key::Space]) {
            let context = || {
                reads += 1;
                Some("教授が来た。".to_owned())
            };
            composer.press(&converter, context, key);
        }
        assert_eq!(reads, 1);
    }

    #[test]
    fn the_app_text_picks_the_words() {
        let mut session = Session::with(lecture());
        session.context = Some("教授が来た。".to_owned());
        assert_eq!(session.enter("kouen").shown(), "講演");
    }

    #[test]
    fn committed_text_stands_in_for_missing_app_text() {
        let mut session = Session::with(lecture()).enter("kyouju");
        session.context = None;
        session.press(Key::Enter);
        assert_eq!(session.enter("kouen").shown(), "講演");
    }

    #[test]
    fn a_terminated_input_counts_as_committed() {
        let mut session = Session::with(lecture()).enter("kyouju");
        session.context = None;
        session.composer.terminated();
        assert!(session.composer.is_empty());
        assert_eq!(session.enter("kouen").shown(), "講演");
    }

    #[test]
    fn an_escaped_input_is_not_remembered() {
        let mut session = Session::with(lecture()).enter("kyouju");
        session.context = None;
        session.press(Key::Escape);
        assert_eq!(session.enter("kouen").shown(), "公園");
    }

    #[test]
    fn an_input_started_while_choosing_follows_the_committed_words() {
        let mut session = Session::with(lecture()).enter("kyouju");
        session = session.then(&[Key::Space]);
        session.press(Key::Char('k'));
        assert_eq!(session.enter("ouen").shown(), "講演");
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }
    }

    fn assert_shows_every_key(composer: &Composer) {
        let (input, choice) = match &composer.state {
            State::Empty => return,
            State::Typing(input) => (input, None),
            State::Choosing(input, choice) => (input, Some(choice)),
        };
        let mut covered = 0;
        for phrase in &input.phrases {
            assert_eq!(phrase.keys.start, covered);
            covered = phrase.keys.end;
            let words: String = phrase.words.iter().map(|w| w.keys.as_str()).collect();
            assert_eq!(words, input.keys[phrase.keys.clone()]);
            assert!(!phrase.text.is_empty());
        }
        assert_eq!(covered, input.keys.len());
        assert!(!input.keys.is_empty() && input.keys.len() <= MAX_KEYS);
        let view = composer.view();
        let focused = view.phrases.iter().filter(|phrase| phrase.focused).count();
        assert_eq!(focused, usize::from(choice.is_some()));
        if let Some(list) = view.candidates {
            assert!(list.selected < list.texts.len());
        }
    }

    #[test]
    fn random_keys_never_lose_input() {
        let chars: Vec<char> = "aaiiuueeooknnnsthmyrwgPR1.,- /".chars().collect();
        let rare = [Key::Enter, Key::Escape, Key::Other, Key::Char('あ')];
        let often = KEYS.into_iter().filter(|key| !rare.contains(key));
        let often: Vec<_> = often.collect();
        let mut random = Random(0x2545_f491_4f6c_dd1d);
        let mut session = Session::new();
        let mut longest = 0;
        for _ in 0..6000 {
            let key = match random.below(100) {
                0..60 => Key::Char(chars[random.below(chars.len())]),
                60..99 => often[random.below(often.len())],
                _ => rare[random.below(rare.len())],
            };
            let accepts = session.composer.accepts(key);
            let response = session.press(key);
            assert!(accepts || response == PASSED, "{key:?}");
            assert_shows_every_key(&session.composer);
            if let State::Typing(input) = &session.composer.state {
                longest = longest.max(input.keys.len());
            }
        }
        assert!(longest > 30, "{longest}");
    }

    #[test]
    fn symbols_and_spaces_are_skipped_when_choosing_a_phrase() {
        assert_eq!(session("make.").then(&[Key::Left]).shown(), "[負け]|。");
        let mut session = session("kouenwohanasu,watashiha.").then(&[Key::Left]);
        assert_eq!(session.shown(), "公園を|話す|、|[私は]|。");
        session = session.then(&[Key::Right, Key::Left]);
        assert_eq!(session.shown(), "公園を|[話す]|、|私は|。");
        session = session.then(&[Key::Right]);
        assert_eq!(session.shown(), "公園を|話す|、|[私は]|。");
        let only_symbols = Session::new().enter(".").then(&[Key::Left, Key::Right]);
        assert_eq!(only_symbols.shown(), "[。]");
    }

    #[test]
    fn a_phrase_of_one_kana_does_not_get_shorter() {
        for keys in ["ka", "kya", "a"] {
            let session = session(keys).then(&[Key::Left]);
            let shown = session.shown();
            assert_eq!(session.then(&[Key::ShiftLeft]).shown(), shown, "{keys}");
        }
    }

    #[test]
    fn boundaries_follow_the_reading_that_is_shown() {
        let words =
            "きんえん 1 1 100 禁煙\nきんえ 1 1 100 近江\nき 1 1 3000 木\nんえん 1 1 100 ん円";
        let session = |keys| Session::of(words).enter(keys);
        let shorter = session("kinen").then(&[Key::Left, Key::ShiftLeft]);
        assert_eq!(shorter.shown(), "[近江]|n");
        let shorter = shorter.then(&[Key::ShiftLeft]);
        assert_eq!(shorter.phrase_keys(), ["kin", "en"]);

        let mut longer = session("kinen").then(&[Key::Left, Key::ShiftLeft]);
        for _ in 0..2 {
            longer = longer.then(&[Key::ShiftLeft]);
        }
        assert_eq!(longer.shown(), "[木]|ん円");
        assert_eq!(longer.then(&[Key::ShiftRight]).phrase_keys(), ["kin", "en"]);
    }

    #[test]
    fn a_number_chooses_from_the_page_that_is_shown() {
        let words: String = (1..=12)
            .map(|n| format!("か 1 1 {} 蚊{n}\n", 1000 + n))
            .collect();
        let open = || {
            Session::of(words.trim_end())
                .enter("ka")
                .then(&[Key::Space])
        };
        let picked = open().then(&[Key::Char('3')]);
        assert_eq!(picked.shown(), "[蚊3]");
        assert_eq!(picked.list().unwrap().1, 2);
        let picked = picked.then(&[Key::Char('9'), Key::Down, Key::Char('2')]);
        assert_eq!(picked.shown(), "[蚊11]");
        assert_eq!(open().press(Key::Char('0')), committed("蚊1", false));
        let mut closed = open().then(&[Key::Left]);
        assert_eq!(closed.press(Key::Char('3')), committed("蚊1", false));
        assert_eq!(closed.shown(), "3");
    }
}
