use crossterm::{
    cursor::{MoveTo, Show},
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind,
    },
    execute, queue,
    style::{
        Attribute, Color, Print, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor,
    },
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    borrow::Cow,
    io::{self, IsTerminal, Write},
};
use unicode_width::UnicodeWidthChar;

#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

#[cfg(unix)]
static ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
static SIGNAL: AtomicI32 = AtomicI32::new(0);

#[cfg(unix)]
pub fn install_signal_handlers() -> io::Result<()> {
    use signal_hook::{consts::signal::*, low_level};
    for signal in [SIGINT, SIGTERM, SIGHUP, SIGQUIT] {
        unsafe {
            low_level::register(signal, move || {
                if ACTIVE.load(Ordering::Relaxed) {
                    SIGNAL.store(signal, Ordering::Relaxed);
                    // Wake Crossterm's blocking reader so the main thread can restore the tty.
                    let _ = low_level::raise(SIGWINCH);
                } else {
                    let _ = low_level::emulate_default_handler(signal);
                }
            })?;
        }
    }
    Ok(())
}

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn zh() -> bool {
    std::env::var("PI_Lang").as_deref() == Ok("zh")
}

pub fn score(option: &str, query: &str) -> Option<i64> {
    Mode::Script.matches(option, query, |_| {})
}

fn match_word(option: &str, needle: &str, mut mark: impl FnMut(usize)) -> Option<i64> {
    if let Some(index) = option.find(needle) {
        for (offset, _) in needle.char_indices() {
            mark(index + offset);
        }
        return Some(if option == needle {
            100_000
        } else if index == 0 {
            90_000 - (option.len() - needle.len()) as i64
        } else {
            70_000 - index as i64
        });
    }
    let mut haystack = option.char_indices();
    let mut score = 1_000 + (30 - (option.len() as i64 - needle.len() as i64)).max(0);
    let mut previous = 0;
    for ch in needle.chars() {
        let (position, _) = haystack.find(|(_, candidate)| *candidate == ch)?;
        score += 10;
        if position == previous {
            score += 15;
        }
        if position == 0 {
            score += 12;
        }
        if option[..position]
            .chars()
            .next_back()
            .is_some_and(|previous| " _-./:".contains(previous))
        {
            score += 8;
        }
        score -= (position - previous) as i64;
        previous = position + ch.len_utf8();
        mark(position);
    }
    Some(score)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Single,
    Multiple,
    Script,
}

impl Mode {
    fn matches(self, label: &str, query: &str, mut mark: impl FnMut(usize)) -> Option<i64> {
        if self == Self::Script {
            return query.split_whitespace().try_fold(0, |score, word| {
                match_word(label, word, &mut mark).map(|weight| score + weight)
            });
        }
        let mut haystack = label.char_indices();
        let mut end = 0;
        let mut score = 0;
        for ch in query.chars() {
            let (position, _) = haystack.find(|(_, candidate)| *candidate == ch)?;
            score += if position == end { 5 } else { 1 };
            score -= position as i64;
            end = position + ch.len_utf8();
            mark(position);
        }
        Some(score)
    }
}

struct Screen {
    mouse: bool,
    #[cfg(unix)]
    signal_mask: libc::sigset_t,
}

impl Drop for Screen {
    fn drop(&mut self) {
        if self.mouse {
            let _ = execute!(io::stdout(), DisableMouseCapture);
        }
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            ResetColor,
            Show,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
        #[cfg(unix)]
        {
            ACTIVE.store(false, Ordering::Relaxed);
            unsafe {
                libc::pthread_sigmask(libc::SIG_SETMASK, &self.signal_mask, std::ptr::null_mut());
            }
        }
    }
}

fn clean_label(label: &str) -> Cow<'_, str> {
    if label.chars().any(char::is_control) {
        Cow::Owned(label.chars().filter(|ch| !ch.is_control()).collect())
    } else {
        Cow::Borrowed(label)
    }
}

pub fn select(prompt: &str, options: &[String], mode: Mode) -> io::Result<Vec<usize>> {
    let labels = options
        .iter()
        .map(|label| clean_label(label))
        .collect::<Vec<_>>();
    select_labels(prompt, 0, &labels, None, mode)
}

pub fn select_scripts(
    prompt: &str,
    heading_accent: usize,
    options: &[(&str, &str)],
) -> io::Result<Vec<usize>> {
    let mut labels = Vec::with_capacity(options.len());
    let mut splits = Vec::with_capacity(options.len());
    for (name, command) in options {
        let name = clean_label(name);
        // Keep multiline package scripts on a single preview line.
        let command = if command.contains(['\r', '\n', '\t']) {
            Cow::Owned(command.replace(['\r', '\n', '\t'], " "))
        } else {
            Cow::Borrowed(*command)
        };
        let command = clean_label(&command);
        splits.push(name.len());
        labels.push(Cow::Owned(format!("{name} {command}")));
    }
    select_labels(prompt, heading_accent, &labels, Some(&splits), Mode::Script)
}

#[derive(PartialEq)]
struct Paint {
    text: String,
    highlighted: Vec<usize>,
    foreground: Color,
    background: Color,
    bold: bool,
}

fn select_labels(
    prompt: &str,
    heading_accent: usize,
    labels: &[Cow<'_, str>],
    splits: Option<&[usize]>,
    mode: Mode,
) -> io::Result<Vec<usize>> {
    if labels.is_empty() || !interactive() {
        return Ok(Vec::new());
    }
    let searchable: Vec<_> = labels
        .iter()
        .map(|label| {
            if label.is_ascii() && !label.bytes().any(|byte| byte.is_ascii_uppercase()) {
                Cow::Borrowed(label.as_ref())
            } else {
                Cow::Owned(label.to_lowercase())
            }
        })
        .collect();
    let multiple = mode == Mode::Multiple;
    let script = mode == Mode::Script;
    let mouse = script && !crate::history::enabled("CCOMMAND_NO_MOUSE");
    #[cfg(unix)]
    let signal_mask = unsafe {
        // The picker needs SIGWINCH even if its parent blocked it.
        let mut wakeup = std::mem::MaybeUninit::uninit();
        let mut previous = std::mem::MaybeUninit::uninit();
        libc::sigemptyset(wakeup.as_mut_ptr());
        libc::sigaddset(wakeup.as_mut_ptr(), libc::SIGWINCH);
        let result =
            libc::pthread_sigmask(libc::SIG_UNBLOCK, wakeup.as_ptr(), previous.as_mut_ptr());
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        previous.assume_init()
    };
    let _screen = Screen {
        mouse,
        #[cfg(unix)]
        signal_mask,
    };
    #[cfg(unix)]
    ACTIVE.store(true, Ordering::Relaxed);
    terminal::enable_raw_mode()?;
    let mut out = io::stdout().lock();
    execute!(out, EnterAlternateScreen, Show)?;
    if mouse {
        match execute!(out, EnableMouseCapture) {
            Err(error) if error.kind() != io::ErrorKind::Unsupported => return Err(error),
            _ => {}
        }
    }
    match execute!(out, EnableBracketedPaste) {
        Err(error) if error.kind() != io::ErrorKind::Unsupported => return Err(error),
        _ => {}
    }
    let mut query = Vec::<char>::new();
    let mut input_cursor = 0;
    let mut selected = vec![false; labels.len()];
    let mut matches: Vec<_> = (0..labels.len()).collect();
    let mut ranked = Vec::new();
    let mut last_query = String::new();
    let mut cursor = 0usize;
    let mut offset = 0usize;
    let mut previous: Vec<Paint> = Vec::new();
    let mut previous_size = None;
    let colors = std::env::var_os("NO_COLOR").is_none();
    #[cfg(unix)]
    let mut reader_ready = false;
    loop {
        let (width, height) = terminal::size()?;
        if previous_size
            .replace((width, height))
            .is_some_and(|size| size != (width, height))
        {
            queue!(out, Clear(ClearType::All))?;
            previous.clear();
        }
        let option_rows = usize::from(height.saturating_sub(3));
        let paired = splits.is_some() && option_rows >= 2;
        let limit = if paired { option_rows / 2 } else { option_rows };
        if limit > 0 {
            offset = offset.min(cursor).max((cursor + 1).saturating_sub(limit));
        }
        let input: String = query.iter().collect();
        let mut rows = vec![prompt.to_owned(), format!("> {input}")];
        // Associate physical lines with their searchable fragment and its indentation.
        let mut sources = vec![None, None];
        for (line, &id) in matches.iter().enumerate().skip(offset).take(limit) {
            let active = cursor == line;
            let marker = if active { '›' } else { ' ' };
            let prefix = if multiple {
                format!("{marker} [{}] ", if selected[id] { 'x' } else { ' ' })
            } else {
                format!("{marker} ")
            };
            let label = labels[id].as_ref();
            if let Some(splits) = splits.filter(|_| paired) {
                let split = splits[id];
                rows.push(format!("{prefix}{}", &label[..split]));
                sources.push(Some((id, 0, split, prefix.len(), active)));
                rows.push(format!("  {}", &label[split + 1..]));
                sources.push(Some((id, split + 1, label.len(), 2, active)));
            } else {
                rows.push(format!("{prefix}{label}"));
                sources.push(Some((id, 0, label.len(), prefix.len(), active)));
            }
        }
        if matches.is_empty() && option_rows > 0 {
            rows.push(if zh() {
                "  没有匹配项".into()
            } else {
                "  No matches".into()
            });
        }
        rows.resize(usize::from(height), String::new());
        if let Some(footer) = rows.last_mut() {
            *footer = if multiple && zh() {
                format!(
                    "{}/{}  ↑↓ 移动 · 空格选择 · Enter 确认 · Esc 取消",
                    matches.len(),
                    labels.len()
                )
            } else if zh() {
                format!(
                    "{}/{}  ↑↓ 移动 · Enter 确认 · Esc 取消",
                    matches.len(),
                    labels.len()
                )
            } else if multiple {
                format!(
                    "{}/{}  ↑↓ Move · Space Select · Enter Confirm · Esc Cancel",
                    matches.len(),
                    labels.len()
                )
            } else {
                format!(
                    "{}/{}  ↑↓ Move · Enter Confirm · Esc Cancel",
                    matches.len(),
                    labels.len()
                )
            };
        }
        let lower_query = last_query.as_str();
        let warm = splits.is_some();
        let accent = Color::AnsiValue(if warm { 179 } else { 37 });
        let mut frame = Vec::with_capacity(rows.len());
        for (y, mut row) in rows.into_iter().enumerate() {
            let mut remaining = usize::from(width.saturating_sub(1));
            let mut end = 0;
            for (index, ch) in row.char_indices() {
                let cells = ch.width().unwrap_or(0);
                if cells > remaining {
                    break;
                }
                remaining -= cells;
                end = index + ch.len_utf8();
            }
            row.truncate(end);
            let source = sources
                .get(y)
                .and_then(|source| *source)
                .filter(|_| y + 1 < usize::from(height));
            let mut highlighted = Vec::new();
            let mut foreground = if colors && y == 1 {
                accent
            } else {
                Color::Reset
            };
            let mut background = Color::Reset;
            let mut bold = colors && warm && y == 0;
            if let Some((id, from, to, prefix, active)) = source {
                if colors && warm {
                    if active {
                        background = Color::AnsiValue(235);
                        foreground = Color::AnsiValue(if from == 0 { 230 } else { 250 });
                    } else if from != 0 {
                        foreground = Color::DarkGrey;
                    }
                    bold = from == 0;
                }
                if colors && !lower_query.trim().is_empty() {
                    let mut matched = Vec::new();
                    mode.matches(&searchable[id], lower_query, |position| {
                        matched.push(position)
                    });
                    matched.sort_unstable();
                    matched.dedup();
                    let mut lower_offset = 0;
                    let mut matching = matched.into_iter().peekable();
                    for (position, ch) in labels[id].char_indices() {
                        if position >= to
                            || (position >= from && prefix + position - from >= row.len())
                        {
                            break;
                        }
                        let end =
                            lower_offset + ch.to_lowercase().map(char::len_utf8).sum::<usize>();
                        if matching.peek().is_some_and(|&offset| offset < end) {
                            if position >= from {
                                highlighted.push(prefix + position - from);
                            }
                            while matching.peek().is_some_and(|&offset| offset < end) {
                                matching.next();
                            }
                        }
                        lower_offset = end;
                    }
                }
            }
            let paint = Paint {
                text: row,
                highlighted,
                foreground,
                background,
                bold,
            };
            let old = previous.get(y);
            if old != Some(&paint) && (old.is_some() || !paint.text.is_empty()) {
                queue!(out, MoveTo(0, y as u16))?;
                if colors {
                    if foreground != Color::Reset {
                        queue!(out, SetForegroundColor(foreground))?;
                    }
                    if background != Color::Reset {
                        queue!(out, SetBackgroundColor(background))?;
                    }
                    if bold {
                        queue!(out, SetAttribute(Attribute::Bold))?;
                    }
                }
                let mut start = 0;
                if colors && y == 0 && heading_accent > 0 {
                    start = heading_accent.min(paint.text.len());
                    queue!(
                        out,
                        SetForegroundColor(accent),
                        Print(&paint.text[..start]),
                        SetForegroundColor(foreground)
                    )?;
                } else if colors && paint.text.starts_with("› ") {
                    queue!(
                        out,
                        SetForegroundColor(accent),
                        Print("› "),
                        SetForegroundColor(foreground)
                    )?;
                    start = "› ".len();
                }
                let mut next = paint.highlighted.iter().copied().peekable();
                while let Some(index) = next.next() {
                    let mut end = index + paint.text[index..].chars().next().unwrap().len_utf8();
                    while next.peek() == Some(&end) {
                        next.next();
                        end += paint.text[end..].chars().next().unwrap().len_utf8();
                    }
                    queue!(
                        out,
                        Print(&paint.text[start..index]),
                        SetBackgroundColor(Color::AnsiValue(if warm { 94 } else { 23 })),
                        SetForegroundColor(Color::AnsiValue(if warm { 223 } else { 255 })),
                        SetAttribute(Attribute::Bold),
                        Print(&paint.text[index..end]),
                        SetAttribute(if bold {
                            Attribute::Bold
                        } else {
                            Attribute::NormalIntensity
                        }),
                        SetBackgroundColor(background),
                        SetForegroundColor(foreground)
                    )?;
                    start = end;
                }
                queue!(out, Print(&paint.text[start..]))?;
                if background != Color::Reset
                    || old.is_some_and(|old| {
                        old.background != Color::Reset
                            || old
                                .text
                                .chars()
                                .map(|ch| ch.width().unwrap_or(0))
                                .sum::<usize>()
                                > usize::from(width.saturating_sub(1)) - remaining
                    })
                {
                    queue!(out, Clear(ClearType::UntilNewLine))?;
                }
                if foreground != Color::Reset || background != Color::Reset || bold {
                    queue!(out, SetAttribute(Attribute::Reset))?;
                }
            }
            frame.push(paint);
        }
        if height > 2 {
            let column = 2 + query[..input_cursor]
                .iter()
                .map(|ch| ch.width().unwrap_or(0))
                .sum::<usize>();
            queue!(
                out,
                MoveTo(column.min(usize::from(width.saturating_sub(1))) as u16, 1)
            )?;
        }
        out.flush()?;
        previous = frame;

        #[cfg(unix)]
        if !reader_ready {
            event::poll(std::time::Duration::ZERO)?;
            reader_ready = true;
            // Repeat any wakeup sent before Crossterm installed its handler.
            if SIGNAL.load(Ordering::Relaxed) != 0 || terminal::size()? != (width, height) {
                signal_hook::low_level::raise(libc::SIGWINCH)?;
            }
        }
        let event = event::read();
        #[cfg(unix)]
        {
            let signal = SIGNAL.load(Ordering::Relaxed);
            if signal != 0 {
                drop(out);
                drop(_screen);
                signal_hook::low_level::emulate_default_handler(signal)?;
                std::process::exit(128 + signal);
            }
        }
        let event = event?;

        let mut query_changed = false;
        match event {
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => cursor = cursor.saturating_sub(1),
                MouseEventKind::ScrollDown => {
                    cursor = (cursor + 1).min(matches.len().saturating_sub(1))
                }
                _ => {}
            },
            Event::Paste(paste) => {
                let pasted: Vec<_> = paste.chars().filter(|ch| !ch.is_control()).collect();
                let count = pasted.len();
                query.splice(input_cursor..input_cursor, pasted);
                input_cursor += count;
                query_changed = true;
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc if query.is_empty() => return Ok(Vec::new()),
                KeyCode::Esc | KeyCode::Char('u')
                    if key.code == KeyCode::Esc
                        || key.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    query.clear();
                    input_cursor = 0;
                    query_changed = true;
                }
                KeyCode::Char('c' | 'd') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(Vec::new());
                }
                KeyCode::Enter if script && matches.is_empty() => {
                    write!(out, "\x07")?;
                }
                KeyCode::Enter => {
                    if multiple && selected.iter().any(|&on| on) {
                        return Ok(selected
                            .iter()
                            .enumerate()
                            .filter_map(|(id, &on)| on.then_some(id))
                            .collect());
                    }
                    return Ok(matches.get(cursor).copied().into_iter().collect());
                }
                KeyCode::Up if !matches.is_empty() => {
                    cursor = cursor.checked_sub(1).unwrap_or(matches.len() - 1);
                }
                KeyCode::Down if !matches.is_empty() => cursor = (cursor + 1) % matches.len(),
                KeyCode::PageUp => cursor = cursor.saturating_sub(limit),
                KeyCode::PageDown => cursor = (cursor + limit).min(matches.len().saturating_sub(1)),
                KeyCode::Char(' ') if multiple => {
                    if let Some(&id) = matches.get(cursor) {
                        selected[id] = !selected[id];
                    }
                }
                KeyCode::Tab => {
                    if let Some(&id) = matches.get(cursor) {
                        query = labels[id].chars().collect();
                        input_cursor = query.len();
                        query_changed = true;
                    }
                }
                KeyCode::Left => input_cursor = input_cursor.saturating_sub(1),
                KeyCode::Right => input_cursor = (input_cursor + 1).min(query.len()),
                KeyCode::Home if script => cursor = 0,
                KeyCode::End if script => cursor = matches.len().saturating_sub(1),
                KeyCode::Home => input_cursor = 0,
                KeyCode::End => input_cursor = query.len(),
                KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    input_cursor = 0;
                }
                KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    input_cursor = query.len();
                }
                KeyCode::Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    query.insert(input_cursor, ch);
                    input_cursor += 1;
                    query_changed = true;
                }
                KeyCode::Backspace if input_cursor > 0 => {
                    input_cursor -= 1;
                    query.remove(input_cursor);
                    query_changed = true;
                }
                KeyCode::Delete if input_cursor < query.len() => {
                    query.remove(input_cursor);
                    query_changed = true;
                }
                _ => {}
            },
            _ => {}
        }
        if query_changed {
            refilter(
                &searchable,
                &query,
                &mut matches,
                &mut ranked,
                &mut last_query,
                mode,
            );
            cursor = 0;
        }
    }
}

fn refilter(
    labels: &[Cow<'_, str>],
    query: &[char],
    matches: &mut Vec<usize>,
    ranked: &mut Vec<(i64, usize)>,
    last_query: &mut String,
    mode: Mode,
) {
    let query = query.iter().collect::<String>().to_lowercase();
    if query == *last_query {
        return;
    }
    ranked.clear();
    if query.is_empty() {
        matches.clear();
        matches.extend(0..labels.len());
    } else {
        let score = |id: usize| {
            mode.matches(labels[id].as_ref(), &query, |_| {})
                .map(|score| (score, id))
        };
        if query.starts_with(last_query.as_str()) {
            ranked.extend(matches.iter().copied().filter_map(score));
        } else {
            ranked.extend((0..labels.len()).filter_map(score));
        }
        ranked.sort_unstable_by_key(|&(score, id)| (std::cmp::Reverse(score), id));
        matches.clear();
        matches.extend(ranked.iter().map(|&(_, id)| id));
    }
    *last_query = query;
}
