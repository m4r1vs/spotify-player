mod client;
mod commands;
mod handlers;

use crate::config;
use rspotify::model::{AlbumId, ArtistId, Id, PlaylistId, TrackId};
use serde::{Deserialize, Serialize};

const MAX_REQUEST_SIZE: usize = 4096;

pub use client::start_socket;
pub use handlers::handle_cli_subcommand;

#[derive(Debug, Serialize, Deserialize, clap::ValueEnum, Clone, PartialEq, Eq)]
pub enum Key {
    Playback,
    Devices,
    UserPlaylists,
    UserLikedTracks,
    UserSavedAlbums,
    UserFollowedArtists,
    UserTopTracks,
    Queue,
}

#[derive(Debug, Serialize, Deserialize, clap::ValueEnum, Clone, PartialEq, Eq)]
pub enum ContextType {
    Playlist,
    Album,
    Artist,
}

#[derive(Debug, Serialize, Deserialize, clap::ValueEnum, Clone, PartialEq, Eq)]
pub enum ItemType {
    Playlist,
    Album,
    Artist,
    Track,
}

#[derive(Debug, Serialize, Deserialize, clap::ValueEnum, Clone, Copy, PartialEq, Eq)]
pub enum QueueItemType {
    Track,
    Album,
    Episode,
}

/// Spotify item's ID
enum ItemId {
    Playlist(PlaylistId<'static>),
    Artist(ArtistId<'static>),
    Album(AlbumId<'static>),
    Track(TrackId<'static>),
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum GetRequest {
    Key(Key),
    Item(ItemType, IdOrName),
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum IdOrName {
    Id(String),
    Name(String),
}

#[derive(Debug, Serialize, Deserialize, clap::ValueEnum, Clone, Copy, PartialEq, Eq)]
pub enum EditAction {
    Add,
    Delete,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum PlaylistCommand {
    New {
        name: String,
        public: bool,
        collab: bool,
        description: String,
    },
    Delete {
        id: PlaylistId<'static>,
    },
    List,
    Import {
        from: PlaylistId<'static>,
        to: PlaylistId<'static>,
        delete: bool,
    },
    Fork {
        id: PlaylistId<'static>,
    },
    Sync {
        id: Option<PlaylistId<'static>>,
        delete: bool,
    },
    Edit {
        action: EditAction,
        playlist_id: PlaylistId<'static>,
        track_id: Option<TrackId<'static>>,
        album_id: Option<AlbumId<'static>>,
    },
    /// Create a playlist from an album, by default the album of the currently playing track.
    FromAlbum {
        album_id: Option<AlbumId<'static>>,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Command {
    StartContext {
        context_type: ContextType,
        id_or_name: IdOrName,
        shuffle: bool,
    },
    StartTrack(IdOrName),
    StartLikedTracks {
        limit: usize,
        random: bool,
    },
    StartRadio(ItemType, IdOrName),
    PlayPause,
    Play,
    Pause,
    Next,
    Previous,
    Shuffle,
    Repeat,
    Volume {
        percent: i8,
        is_offset: bool,
    },
    Seek(i64),
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Request {
    Get(GetRequest),
    Playback(Command),
    Queue {
        item_type: QueueItemType,
        id_or_name: IdOrName,
    },
    Connect(IdOrName),
    Like {
        unlike: bool,
    },
    Playlist(PlaylistCommand),
    Search {
        query: String,
    },
    Lyrics {
        id_or_name: Option<IdOrName>,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Response {
    Ok(Vec<u8>),
    Err(Vec<u8>),
}

impl From<ContextType> for ItemType {
    fn from(value: ContextType) -> Self {
        match value {
            ContextType::Playlist => Self::Playlist,
            ContextType::Album => Self::Album,
            ContextType::Artist => Self::Artist,
        }
    }
}

impl ItemId {
    pub fn uri(&self) -> String {
        match self {
            ItemId::Playlist(id) => id.uri(),
            ItemId::Artist(id) => id.uri(),
            ItemId::Album(id) => id.uri(),
            ItemId::Track(id) => id.uri(),
        }
    }
}

pub fn init_cli() -> anyhow::Result<clap::Command> {
    let default_cache_folder = config::get_cache_folder_path()?;
    let default_config_folder = config::get_config_folder_path()?;

    let cmd = clap::Command::new(env!("CARGO_PKG_NAME"))
        .version(env!("CARGO_PKG_VERSION"))
        .about(env!("CARGO_PKG_DESCRIPTION"))
        .author(env!("CARGO_PKG_AUTHORS"))
        .subcommand(commands::init_get_subcommand())
        .subcommand(commands::init_playback_subcommand())
        .subcommand(commands::init_queue_subcommand())
        .subcommand(commands::init_connect_subcommand())
        .subcommand(commands::init_like_command())
        .subcommand(commands::init_authenticate_command())
        .subcommand(commands::init_playlist_subcommand())
        .subcommand(commands::init_generate_command())
        .subcommand(commands::init_search_command())
        .subcommand(commands::init_print_features_command())
        .subcommand(commands::init_lyrics_command())
        .arg(
            clap::Arg::new("theme")
                .short('t')
                .long("theme")
                .value_name("THEME")
                .help("Application theme"),
        )
        .arg(
            clap::Arg::new("config-folder")
                .short('c')
                .long("config-folder")
                .value_name("FOLDER")
                .default_value(default_config_folder.into_os_string())
                .help("Path to the application's config folder"),
        )
        .arg(
            clap::Arg::new("cache-folder")
                .short('C')
                .long("cache-folder")
                .value_name("FOLDER")
                .default_value(default_cache_folder.into_os_string())
                .help("Path to the application's cache folder"),
        )
        .arg(
            clap::Arg::new("config-override")
                .short('o')
                .long("config-override")
                .value_name("KEY=VALUE")
                .action(clap::ArgAction::Append)
                .help("Override a config option (e.g. -o device.volume=80 -o theme=dracula)"),
        );

    #[cfg(feature = "daemon")]
    let cmd = cmd.arg(
        clap::Arg::new("daemon")
            .short('d')
            .long("daemon")
            .action(clap::ArgAction::SetTrue)
            .help("Running the application as a daemon"),
    );

    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_request(args: &[&str]) -> anyhow::Result<Request> {
        let matches = init_cli()?.try_get_matches_from(args)?;
        let (cmd, sub_args) = matches
            .subcommand()
            .ok_or_else(|| anyhow::anyhow!("missing subcommand"))?;
        handlers::build_request(cmd, sub_args)
    }

    #[test]
    fn parses_cli_subcommands_into_requests() {
        assert_eq!(
            parse_request(&["spotify_player", "search", "miles davis"]).unwrap(),
            Request::Search {
                query: "miles davis".to_string(),
            }
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playback",
                "start",
                "context",
                "--id",
                "4aawyAB9vmqN3uQ7FjRGTy",
                "album",
            ])
            .unwrap(),
            Request::Playback(Command::StartContext {
                context_type: ContextType::Album,
                id_or_name: IdOrName::Id("4aawyAB9vmqN3uQ7FjRGTy".to_string()),
                shuffle: false,
            })
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playback",
                "start",
                "context",
                "-s",
                "--name",
                "Kind of Blue",
                "album",
            ])
            .unwrap(),
            Request::Playback(Command::StartContext {
                context_type: ContextType::Album,
                id_or_name: IdOrName::Name("Kind of Blue".to_string()),
                shuffle: true,
            })
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playback",
                "start",
                "track",
                "--id",
                "3n3Ppam7vgaVa1iaRUc9Lp",
            ])
            .unwrap(),
            Request::Playback(Command::StartTrack(IdOrName::Id(
                "3n3Ppam7vgaVa1iaRUc9Lp".to_string(),
            )))
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playback",
                "start",
                "liked",
                "--limit",
                "50",
                "--random",
            ])
            .unwrap(),
            Request::Playback(Command::StartLikedTracks {
                limit: 50,
                random: true,
            })
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playback",
                "start",
                "radio",
                "track",
                "--name",
                "So What",
            ])
            .unwrap(),
            Request::Playback(Command::StartRadio(
                ItemType::Track,
                IdOrName::Name("So What".to_string()),
            ))
        );

        assert_eq!(
            parse_request(&["spotify_player", "playlist", "list"]).unwrap(),
            Request::Playlist(PlaylistCommand::List)
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playlist",
                "new",
                "Focus",
                "--public",
                "--collab",
            ])
            .unwrap(),
            Request::Playlist(PlaylistCommand::New {
                name: "Focus".to_string(),
                public: true,
                collab: true,
                description: String::new(),
            })
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playlist",
                "delete",
                "37i9dQZF1DXcBWIGoYBM5M",
            ])
            .unwrap(),
            Request::Playlist(PlaylistCommand::Delete {
                id: PlaylistId::from_id("37i9dQZF1DXcBWIGoYBM5M").unwrap(),
            })
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playlist",
                "import",
                "37i9dQZF1DXcBWIGoYBM5M",
                "37i9dQZF1DX0XUsuxWHRQd",
                "--delete",
            ])
            .unwrap(),
            Request::Playlist(PlaylistCommand::Import {
                from: PlaylistId::from_id("37i9dQZF1DXcBWIGoYBM5M").unwrap(),
                to: PlaylistId::from_id("37i9dQZF1DX0XUsuxWHRQd").unwrap(),
                delete: true,
            })
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playlist",
                "fork",
                "37i9dQZF1DXcBWIGoYBM5M",
            ])
            .unwrap(),
            Request::Playlist(PlaylistCommand::Fork {
                id: PlaylistId::from_id("37i9dQZF1DXcBWIGoYBM5M").unwrap(),
            })
        );

        assert_eq!(
            parse_request(&["spotify_player", "playlist", "sync"]).unwrap(),
            Request::Playlist(PlaylistCommand::Sync {
                id: None,
                delete: false,
            })
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playlist",
                "edit",
                "add",
                "37i9dQZF1DXcBWIGoYBM5M",
                "--track-id",
                "3n3Ppam7vgaVa1iaRUc9Lp",
            ])
            .unwrap(),
            Request::Playlist(PlaylistCommand::Edit {
                action: EditAction::Add,
                playlist_id: PlaylistId::from_id("37i9dQZF1DXcBWIGoYBM5M").unwrap(),
                track_id: Some(TrackId::from_id("3n3Ppam7vgaVa1iaRUc9Lp").unwrap()),
                album_id: None,
            })
        );

        assert_eq!(
            parse_request(&["spotify_player", "playlist", "from-album"]).unwrap(),
            Request::Playlist(PlaylistCommand::FromAlbum { album_id: None })
        );

        assert_eq!(
            parse_request(&[
                "spotify_player",
                "playlist",
                "from-album",
                "4aawyAB9vmqN3uQ7FjRGTy",
            ])
            .unwrap(),
            Request::Playlist(PlaylistCommand::FromAlbum {
                album_id: Some(AlbumId::from_id("4aawyAB9vmqN3uQ7FjRGTy").unwrap()),
            })
        );

        assert!(
            parse_request(&["spotify_player", "playlist", "from-album", "not an id"]).is_err(),
            "invalid album ids are rejected"
        );

        assert_eq!(
            parse_request(&["spotify_player", "get", "key", "playback"]).unwrap(),
            Request::Get(GetRequest::Key(Key::Playback))
        );

        assert_eq!(
            parse_request(&["spotify_player", "get", "key", "queue"]).unwrap(),
            Request::Get(GetRequest::Key(Key::Queue))
        );

        assert_eq!(
            parse_request(&["spotify_player", "connect", "--name", "worknix"]).unwrap(),
            Request::Connect(IdOrName::Name("worknix".to_string()))
        );

        assert_eq!(
            parse_request(&["spotify_player", "connect", "--id", "dev123"]).unwrap(),
            Request::Connect(IdOrName::Id("dev123".to_string()))
        );
    }

    #[test]
    fn parses_playback_queue_and_root_queue_identically() {
        let track_from_playback = parse_request(&[
            "spotify_player",
            "playback",
            "queue",
            "track",
            "--id",
            "3n3Ppam7vgaVa1iaRUc9Lp",
        ])
        .unwrap();
        let track_from_root = parse_request(&[
            "spotify_player",
            "queue",
            "track",
            "--id",
            "3n3Ppam7vgaVa1iaRUc9Lp",
        ])
        .unwrap();
        assert_eq!(
            track_from_playback,
            Request::Queue {
                item_type: QueueItemType::Track,
                id_or_name: IdOrName::Id("3n3Ppam7vgaVa1iaRUc9Lp".to_string()),
            }
        );
        assert_eq!(track_from_playback, track_from_root);

        let flag_before_pos_playback = parse_request(&[
            "spotify_player",
            "playback",
            "queue",
            "--name",
            "Blue in Green",
            "track",
        ])
        .unwrap();
        let flag_before_pos_root = parse_request(&[
            "spotify_player",
            "queue",
            "--name",
            "Blue in Green",
            "track",
        ])
        .unwrap();
        assert_eq!(
            flag_before_pos_playback,
            Request::Queue {
                item_type: QueueItemType::Track,
                id_or_name: IdOrName::Name("Blue in Green".to_string()),
            }
        );
        assert_eq!(flag_before_pos_playback, flag_before_pos_root);

        let album_from_playback = parse_request(&[
            "spotify_player",
            "playback",
            "queue",
            "album",
            "--id",
            "1weenld61qoidwYuZ1GESA",
        ])
        .unwrap();
        let album_from_root = parse_request(&[
            "spotify_player",
            "queue",
            "album",
            "--id",
            "1weenld61qoidwYuZ1GESA",
        ])
        .unwrap();
        assert_eq!(
            album_from_playback,
            Request::Queue {
                item_type: QueueItemType::Album,
                id_or_name: IdOrName::Id("1weenld61qoidwYuZ1GESA".to_string()),
            }
        );
        assert_eq!(album_from_playback, album_from_root);

        let episode_from_playback = parse_request(&[
            "spotify_player",
            "playback",
            "queue",
            "episode",
            "--name",
            "Episode 1",
        ])
        .unwrap();
        let episode_from_root =
            parse_request(&["spotify_player", "queue", "episode", "--name", "Episode 1"]).unwrap();
        assert_eq!(
            episode_from_playback,
            Request::Queue {
                item_type: QueueItemType::Episode,
                id_or_name: IdOrName::Name("Episode 1".to_string()),
            }
        );
        assert_eq!(episode_from_playback, episode_from_root);
    }

    #[test]
    fn rejects_invalid_cli_arguments_without_panicking() {
        let invalid_invocations: &[&[&str]] = &[
            &["spotify_player", "queue"],
            &["spotify_player", "queue", "track"],
            &[
                "spotify_player",
                "queue",
                "track",
                "--id",
                "abc",
                "--name",
                "xyz",
            ],
            &["spotify_player", "queue", "playlist", "--id", "abc"],
            &["spotify_player", "playback", "queue"],
            &["spotify_player", "playback", "queue", "album"],
            &[
                "spotify_player",
                "playback",
                "start",
                "radio",
                "--id",
                "abc",
            ],
            &["spotify_player", "playlist", "new"],
            &["spotify_player", "playlist", "delete"],
            &[
                "spotify_player",
                "playlist",
                "import",
                "37i9dQZF1DXcBWIGoYBM5M",
            ],
            &["spotify_player", "playlist", "fork"],
        ];

        for args in invalid_invocations {
            let cli = init_cli().unwrap();
            assert!(
                cli.try_get_matches_from(*args).is_err(),
                "expected clap validation error for {args:?}"
            );
        }
    }

    #[test]
    fn request_and_response_json_round_trip_within_bounds() {
        let requests = vec![
            Request::Queue {
                item_type: QueueItemType::Track,
                id_or_name: IdOrName::Id("3n3Ppam7vgaVa1iaRUc9Lp".to_string()),
            },
            Request::Queue {
                item_type: QueueItemType::Album,
                id_or_name: IdOrName::Name("Kind of Blue".to_string()),
            },
            Request::Queue {
                item_type: QueueItemType::Episode,
                id_or_name: IdOrName::Id("512ojhOuo1ktJprKbVcKyQ".to_string()),
            },
            Request::Search {
                query: "miles davis".to_string(),
            },
            Request::Connect(IdOrName::Name("worknix".to_string())),
            Request::Get(GetRequest::Key(Key::Playback)),
        ];

        for req in requests {
            let bytes = serde_json::to_vec(&req).unwrap();
            assert!(
                bytes.len() <= MAX_REQUEST_SIZE,
                "serialized request exceeded MAX_REQUEST_SIZE: {}",
                bytes.len()
            );
            let decoded: Request = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(decoded, req);
        }

        for resp in [
            Response::Ok(br#"{"status":"ok"}"#.to_vec()),
            Response::Err(b"Bad request: no active device".to_vec()),
        ] {
            let bytes = serde_json::to_vec(&resp).unwrap();
            let decoded: Response = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(decoded, resp);
        }
    }

    #[test]
    fn format_response_output_preserves_json_escaped_newlines() {
        let payload = br#"{"description":"first line\nsecond line"}"#;
        let out = handlers::format_response_output(payload);
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["description"], "first line\nsecond line");

        let plain = b"id1: Playlist One\nid2: Playlist Two";
        assert_eq!(
            handlers::format_response_output(plain),
            "id1: Playlist One\nid2: Playlist Two"
        );
    }
}
