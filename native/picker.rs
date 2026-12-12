use crossterm::{
    cursor::{MoveTo, Show},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute, queue,
    style::{Color, Print, ResetColor, SetForegroundColor},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::io::{self, IsTerminal, Write};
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

pub fn score(option: &str, query: &str) -> Option<usize> {
    let mut chars = option.chars().enumerate();
    let mut score = 0;
    let mut previous = 0;
    for (index, needle) in query.chars().enumerate() {
        let (position, _) = chars.find(|(_, ch)| *ch == needle)?;
        score += if index == 0 {
            position
        } else {
            (position - previous - 1) * 2
        };
        previous = position;
    }
    Some(score)
}

struct Screen;

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            ResetColor,
            Show,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
        #[cfg(unix)]
        ACTIVE.store(false, Ordering::Relaxed);
    }
}

pub fn select(prompt: &str, options: &[String], multiple: bool) -> io::Result<Vec<usize>> {
    if options.is_empty() || !interactive() {
        return Ok(Vec::new());
    }
    let labels: Vec<_> = options
        .iter()
        .map(|label| {
            label
                .chars()
                .filter(|ch| !ch.is_control())
                .collect::<String>()
        })
        .collect();
    let searchable: Vec<_> = labels.iter().map(|label| label.to_lowercase()).collect();
    #[cfg(unix)]
    ACTIVE.store(true, Ordering::Relaxed);
    let _screen = Screen;
    terminal::enable_raw_mode()?;
    let mut out = io::stdout().lock();
    execute!(out, EnterAlternateScreen, Show)?;
    match execute!(out, EnableBracketedPaste) {
        Err(error) if error.kind() != io::ErrorKind::Unsupported => return Err(error),
        _ => {}
    }
    let mut query = Vec::<char>::new();
    let mut input_cursor = 0;
    let mut selected = vec![false; options.len()];
    let mut matches: Vec<_> = (0..options.len()).collect();
    let mut cursor = 0usize;
    let mut offset = 0usize;
    let mut previous = Vec::new();
    loop {
        let (width, height) = terminal::size()?;
        let limit = usize::from(height.saturating_sub(3));
        if limit > 0 {
            offset = offset.min(cursor).max((cursor + 1).saturating_sub(limit));
        }
        let input: String = query.iter().collect();
        let mut rows = vec![prompt.to_owned(), format!("> {input}")];
        rows.extend(
            matches
                .iter()
                .enumerate()
                .skip(offset)
                .take(limit)
                .map(|(line, &id)| {
                    let marker = if cursor == line { '›' } else { ' ' };
                    if multiple {
                        format!(
                            "{marker} [{}] {}",
                            if selected[id] { 'x' } else { ' ' },
                            labels[id]
                        )
                    } else {
                        format!("{marker} {}", labels[id])
                    }
                }),
        );
        rows.resize(usize::from(height), String::new());
        if let Some(footer) = rows.last_mut() {
            *footer = if multiple && zh() {
                format!(
                    "{}/{}  ↑↓ 移动 · 空格选择 · Enter 确认 · Esc 取消",
                    matches.len(),
                    options.len()
                )
            } else if zh() {
                format!(
                    "{}/{}  ↑↓ 移动 · Enter 确认 · Esc 取消",
                    matches.len(),
                    options.len()
                )
            } else if multiple {
                format!(
                    "{}/{}  ↑↓ Move · Space Select · Enter Confirm · Esc Cancel",
                    matches.len(),
                    options.len()
                )
            } else {
                format!(
                    "{}/{}  ↑↓ Move · Enter Confirm · Esc Cancel",
                    matches.len(),
                    options.len()
                )
            };
        }
        let mut color = Color::Reset;
        for (y, row) in rows.iter_mut().enumerate() {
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
            let old = previous.get(y).map_or("", String::as_str);
            if old != row {
                let next_color = if row.starts_with('›') || y == 1 {
                    Color::Cyan
                } else {
                    Color::Reset
                };
                if color != next_color {
                    queue!(out, SetForegroundColor(next_color))?;
                    color = next_color;
                }
                queue!(out, MoveTo(0, y as u16), Print(row))?;
                if old.chars().map(|ch| ch.width().unwrap_or(0)).sum::<usize>()
                    > usize::from(width.saturating_sub(1)) - remaining
                {
                    queue!(out, Clear(ClearType::UntilNewLine))?;
                }
            }
        }
        if color != Color::Reset {
            queue!(out, ResetColor)?;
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
        previous = rows;

        #[cfg(unix)]
        let event = loop {
            let signal = SIGNAL.load(Ordering::Relaxed);
            if signal != 0 {
                drop(out);
                drop(_screen);
                signal_hook::low_level::emulate_default_handler(signal)?;
                std::process::exit(128 + signal);
            }
            if event::poll(std::time::Duration::from_millis(50))? {
                break event::read()?;
            }
        };
        #[cfg(windows)]
        let event = event::read()?;

        match event {
            Event::Resize(_, _) => {
                queue!(out, Clear(ClearType::All))?;
                previous.clear();
            }
            Event::Paste(paste) => {
                let pasted: Vec<_> = paste.chars().filter(|ch| !ch.is_control()).collect();
                let count = pasted.len();
                query.splice(input_cursor..input_cursor, pasted);
                input_cursor += count;
                refilter(&searchable, &query, &mut matches);
                cursor = 0;
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc if query.is_empty() => return Ok(Vec::new()),
                KeyCode::Esc | KeyCode::Char('u')
                    if key.code == KeyCode::Esc
                        || key.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    query.clear();
                    input_cursor = 0;
                    refilter(&searchable, &query, &mut matches);
                    cursor = 0;
                }
                KeyCode::Char('c' | 'd') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(Vec::new());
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
                        refilter(&searchable, &query, &mut matches);
                        cursor = 0;
                    }
                }
                KeyCode::Left => input_cursor = input_cursor.saturating_sub(1),
                KeyCode::Right => input_cursor = (input_cursor + 1).min(query.len()),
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
                    refilter(&searchable, &query, &mut matches);
                    cursor = 0;
                }
                KeyCode::Backspace if input_cursor > 0 => {
                    input_cursor -= 1;
                    query.remove(input_cursor);
                    refilter(&searchable, &query, &mut matches);
                    cursor = 0;
                }
                KeyCode::Delete if input_cursor < query.len() => {
                    query.remove(input_cursor);
                    refilter(&searchable, &query, &mut matches);
                    cursor = 0;
                }
                _ => {}
            },
            _ => {}
        }
    }
}

fn refilter(labels: &[String], query: &[char], matches: &mut Vec<usize>) {
    let query = query.iter().collect::<String>().to_lowercase();
    let mut ranked: Vec<_> = labels
        .iter()
        .enumerate()
        .filter_map(|(id, label)| score(label, &query).map(|score| (score, id)))
        .collect();
    ranked.sort_unstable();
    matches.clear();
    matches.extend(ranked.into_iter().map(|(_, id)| id));
}
