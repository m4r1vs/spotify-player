use crate::{
    config,
    state::{
        Album, Artist, ArtistFocusState, BrowsePageUIState, Context, ContextPageUIState,
        DataReadGuard, Id, LibraryFocusState, MutableWindowState, PageState, PageType,
        PlaybackMetadata, PlaylistCreateCurrentField, PlaylistFolderItem, PlaylistPopupAction,
        PopupState, SearchFocusState, SharedState, Track, UIStateGuard,
    },
};
use anyhow::{Context as AnyhowContext, Result};
use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Block, BorderType, Borders, Cell, Gauge, LineGauge, List, ListItem, ListState, Paragraph,
        Row, Table, TableState, Wrap,
    },
    Frame,
};

#[cfg(feature = "image")]
use crate::state::ImageRenderInfo;

type Terminal = ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>;

#[cfg(feature = "image")]
pub mod cover_image;
mod page;
mod playback;
#[cfg(feature = "image")]
pub mod playlist_covers;
mod popup;
pub mod single_line_input;
#[cfg(feature = "streaming")]
pub mod streaming;
pub mod utils;
#[cfg(all(test, feature = "image"))]
mod visual_test;

/// Frame interval of the Playlists page scroll animation. Its per-frame step is tuned for this
/// rate, so the animation runs at it regardless of `app_refresh_duration_in_ms`.
const ANIMATION_FRAME_DURATION: std::time::Duration = std::time::Duration::from_millis(32);

/// Run the application UI
pub fn run(state: &SharedState, mut terminal: Terminal) -> Result<()> {
    let ui_refresh_duration = std::time::Duration::from_millis(
        config::get_config().app_config.app_refresh_duration_in_ms,
    );
    let tick = ui_refresh_duration.min(ANIMATION_FRAME_DURATION);
    let mut last_draw: Option<std::time::Instant> = None;
    let mut last_terminal_size = None;
    let mut last_overlay_state = false;
    let mut last_playlists_scroll = None;

    loop {
        {
            let mut ui = state.ui.lock();
            if !ui.is_running {
                clean_up(terminal).context("clean up UI resources")?;
                std::process::exit(0);
            }

            // Between regular refreshes, still draw while the Playlists page scroll animates or
            // its selection/scroll target changed (an animation may be about to start).
            let refresh_due = last_draw.is_none_or(|t| t.elapsed() >= ui_refresh_duration);
            let playlists_scroll = playlists_scroll_state(&ui);
            let animating = playlists_scroll
                .is_some_and(|s| s.is_animating() || Some(s) != last_playlists_scroll);
            if !refresh_due && !animating {
                drop(ui);
                std::thread::sleep(tick);
                continue;
            }
            last_draw = Some(std::time::Instant::now());

            let terminal_size = terminal.size()?;
            let overlay_state = ui.popup.is_some() || !ui.input_key_sequence.keys.is_empty();

            let resized = Some(terminal_size) != last_terminal_size;
            if resized || overlay_state != last_overlay_state {
                last_terminal_size = Some(terminal_size);
                last_overlay_state = overlay_state;
                #[cfg(feature = "image")]
                {
                    // redraw the cover image when the terminal's size or overlay state changes
                    ui.last_cover_image_render_info = ImageRenderInfo::default();
                    // popups only shrink the Playlists page, so its covers survive overlay changes
                    if resized {
                        ui.last_playlists_page_render_info.covers.clear();
                        ui.last_playlists_page_render_info.font_ratio = None;
                    }
                }
            }

            if let Err(err) = terminal.draw(|frame| {
                // set the background and foreground colors for the application
                let rect = frame.area();
                let block = Block::default().style(ui.theme.app());
                frame.render_widget(block, rect);

                render_application(frame, state, &mut ui, rect);
            }) {
                tracing::error!("Failed to render the application: {err:#}");
            }
            last_playlists_scroll = playlists_scroll_state(&ui);
        }

        std::thread::sleep(tick);
    }
}

/// Scroll-related state of the Playlists page, if it is the current page.
#[derive(Clone, Copy, PartialEq)]
struct PlaylistsScrollState {
    selected_index: usize,
    scroll_offset: f64,
    target_scroll_offset: f64,
}

impl PlaylistsScrollState {
    fn is_animating(self) -> bool {
        (self.scroll_offset - self.target_scroll_offset).abs() > f64::EPSILON
    }
}

fn playlists_scroll_state(ui: &crate::state::UIState) -> Option<PlaylistsScrollState> {
    match ui.current_page() {
        PageState::Playlists { state } => Some(PlaylistsScrollState {
            selected_index: state.selected_index,
            scroll_offset: state.scroll_offset,
            target_scroll_offset: state.target_scroll_offset,
        }),
        _ => None,
    }
}

pub fn init_terminal() -> Result<Terminal> {
    let mut stdout = std::io::stdout();
    crossterm::terminal::enable_raw_mode()?;
    crossterm::execute!(
        stdout,
        crossterm::terminal::EnterAlternateScreen,
        crossterm::event::EnableMouseCapture
    )?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend)?;
    terminal.clear()?;
    Ok(terminal)
}

#[cfg(feature = "image")]
pub fn init_image_picker(state: &SharedState) -> Result<()> {
    let mut ui = state.ui.lock();
    crossterm::terminal::enable_raw_mode()?;
    ui.picker = match ratatui_image::picker::Picker::from_query_stdio() {
        Ok(p) => p,
        Err(err) => {
            tracing::warn!("Failed to initialize query_stdio picker, error: {err:#}");
            ratatui_image::picker::Picker::halfblocks()
        }
    };
    crossterm::terminal::disable_raw_mode()?;

    // ratatui_image might detect the wrong protocol for iTerm2, so override it to the native iTerm2 protocol if detected
    // https://github.com/ratatui/ratatui-image/issues/158
    if is_iterm2() && ui.picker.protocol_type() != ratatui_image::picker::ProtocolType::Iterm2 {
        ui.picker
            .set_protocol_type(ratatui_image::picker::ProtocolType::Iterm2);
        tracing::info!("Detected iTerm2; overriding image protocol to native iTerm2");
    }
    tracing::info!("Image protocol: {:?}", ui.picker.protocol_type());
    Ok(())
}

/// Whether the application is running inside iTerm2.
///
/// iTerm2 sets `TERM_PROGRAM=iTerm.app` locally and forwards `LC_TERMINAL=iTerm2`
/// over SSH, so checking both covers the common cases.
#[cfg(feature = "image")]
fn is_iterm2() -> bool {
    std::env::var("TERM_PROGRAM").is_ok_and(|v| v == "iTerm.app")
        || std::env::var("LC_TERMINAL").is_ok_and(|v| v.eq_ignore_ascii_case("iTerm2"))
}

/// Clean up UI resources before quitting the application
fn clean_up(mut terminal: Terminal) -> Result<()> {
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(
        terminal.backend_mut(),
        crossterm::terminal::LeaveAlternateScreen,
        crossterm::event::DisableMouseCapture,
    )?;
    terminal.show_cursor()?;
    Ok(())
}

/// Render the application
fn render_application(frame: &mut Frame, state: &SharedState, ui: &mut UIStateGuard, rect: Rect) {
    let rect = if let Some(ref title) = config::get_config().app_config.title {
        let height = title.lines().count() as u16;
        let chunks = Layout::vertical([Constraint::Length(height), Constraint::Min(0)]).split(rect);

        let title_widget =
            Paragraph::new(title.as_str()).style(ui.theme.app().fg(ratatui::style::Color::Green));
        frame.render_widget(title_widget, chunks[0]);

        chunks[1]
    } else {
        rect
    };

    // rendering order: playback window -> shortcut help popup -> other popups -> main layout

    // render playback window before other popups and windows to ensure nothing is rendered on top
    // of the playback window, which is to avoid "duplicated images" issue
    // See: https://github.com/aome510/spotify-player/issues/498
    let rect = playback::render_playback_window(frame, state, ui, rect);

    let rect = popup::render_shortcut_help_popup(frame, ui, rect);

    let (rect, is_active) = popup::render_popup(frame, state, ui, rect);

    render_main_layout(is_active, frame, state, ui, rect);
}

/// Render the application's main layout
fn render_main_layout(
    is_active: bool,
    frame: &mut Frame,
    state: &SharedState,
    ui: &mut UIStateGuard,
    rect: Rect,
) {
    let page_type = ui.current_page().page_type();

    match page_type {
        PageType::Library => page::render_library_page(is_active, frame, state, ui, rect),
        PageType::Playlists => page::render_playlists_page(is_active, frame, state, ui, rect),
        PageType::Search => page::render_search_page(is_active, frame, state, ui, rect),
        PageType::Context => page::render_context_page(is_active, frame, state, ui, rect),
        PageType::Browse => page::render_browse_page(is_active, frame, state, ui, rect),
        PageType::Lyrics => page::render_lyrics_page(is_active, frame, state, ui, rect),
        PageType::Queue => page::render_queue_page(frame, state, ui, rect),
        PageType::CommandHelp => page::render_commands_help_page(frame, ui, rect),
        PageType::Logs => page::render_logs_page(frame, state, ui, rect),
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Orientation {
    Vertical,
    #[default]
    Horizontal,
}

impl Orientation {
    /// Construct screen orientation based on the terminal's size
    pub fn from_size(columns: u16, rows: u16) -> Self {
        let ratio = f64::from(columns) / f64::from(rows);

        // a larger ratio has to be used since terminal cells aren't square
        if ratio > 2.3 {
            Self::Horizontal
        } else {
            Self::Vertical
        }
    }

    pub fn layout<I>(self, constraints: I) -> Layout
    where
        I: IntoIterator,
        I::Item: Into<Constraint>,
    {
        match self {
            Self::Vertical => Layout::vertical(constraints),
            Self::Horizontal => Layout::horizontal(constraints),
        }
    }
}
