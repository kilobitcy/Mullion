//! mullion-store —— 会话与凭据持久化。无头、可纯单测,零 UI/GPU/async。
//! 依赖方向:app → store;store 不依赖 core/term/ssh。

pub mod automation;
pub mod cloud;
pub mod credential;
pub mod crypto;
pub mod error;
pub mod group;
pub mod history;
pub mod hotkeys;
pub mod inherit;
pub mod jump;
pub mod kdf;
pub mod known_hosts;
pub mod layout;
pub mod localtime;
pub mod master_key;
pub mod merge;
pub mod migrate;
pub mod model;
pub mod network;
pub mod phone_import;
pub mod portable;
pub mod presence;
pub mod project;
pub mod project_view;
pub mod route;
pub mod search;
pub mod secrets_file;
pub mod settings;
pub mod sftp;
pub mod ssh_config;
pub mod tunnel;
pub mod tunnel_presence;
pub mod vault;

pub use automation::{
    attach_only_command, build_plan, build_plan_attach_measured, build_plan_reattach,
    build_plan_without_tmux, tmux_session_name, AutomationCommand, AutomationPrefs, EnvVar,
    ResolvedAutomation, Step, TmuxChoice, DEFAULT_INITIAL_DELAY_MS, DEFAULT_READY_TIMEOUT_MS,
};
pub use cloud::{
    fingerprint as cloud_fingerprint, load as load_cloud_config, save as save_cloud_config,
    CloudConfig, CLOUD_FILE, DEFAULT_INTERVAL_MIN, DEFAULT_KEEP, DEFAULT_PREFIX,
};
pub use credential::{display_user, Auth, CredentialId, CredentialRecord, InlineAuth};
pub use error::StoreError;
pub use group::GroupRecord;
pub use history::{
    alive_path, history_dir, is_alive, list_records, migrate_legacy, new_instance_id, now_ms,
    now_secs, plan_prune, prune, read_heartbeat, record_path, remove_alive, remove_record,
    save_record, touch_alive, HistoryEntry, ALIVE_GRACE_SECS, HEARTBEAT_INTERVAL_SECS, HISTORY_DIR,
    MAX_RECORDS,
};
pub use hotkeys::{Chord, ChordParseError, KeyName};
pub use inherit::{resolve, PrefsLayer, ResolvedConfig, DEFAULT_SCROLLBACK};
pub use kdf::{derive_key, KdfParams, SALT_LEN};
pub use known_hosts::{HostKeyEntry, KnownHostsFile};
pub use layout::{
    SavedDir, SavedLayout, SavedNodeEntry, SavedTab, SavedTabKind, SavedWindow,
    CURRENT_LAYOUT_SCHEMA,
};
#[cfg(not(target_os = "android"))]
pub use master_key::KeyringSource;
pub use master_key::{InMemoryKey, MasterKeySource};
pub use merge::{DroppedField, MergePlan, MergeRefusal};
pub use migrate::{migrate_v1, SchemaProbe};
pub use model::{
    AppearancePrefs, AuthKind, ColorSpec, ColorTarget, Connection, GroupId, IconKind, IconSpec,
    Identity, Protocol, SecretEntry, SessionId, SessionRecord, TerminalPrefs,
};
pub use network::{JumpRef, NetworkPrefs, ProxyChoice, ProxyEndpoint};
pub use phone_import::{
    install_projects_only, open_cloud_object, project_reachable_secret_keys, PhoneImport,
    Reachable, STAGING_DIR,
};
pub use portable::{
    collect as collect_portable, install as install_pack, open_secrets, read_pack,
    reseal_for_target, seal_secrets, write_pack, Installed, Pack, PackFile, CURRENT_PACK_FORMAT,
    PACK_EXT,
};
pub use presence::{
    presence_dir, presence_path, publish as publish_presence, read_others as read_other_presence,
    sweep as sweep_presence, PRESENCE_DIR,
};
pub use project::{
    can_join, overlay_project, project_tmux_name, validate as validate_project, Memo, ProjectId,
    ProjectIssue, ProjectRecord, SameMachine, TmuxNameOwner,
};
pub use route::{Route, RouteIssue};
pub use secrets_file::Scheme;
pub use settings::{LogLevel, Settings, CURRENT_SETTINGS_SCHEMA, MAX_FONT_PT, MIN_FONT_PT};
pub use sftp::{Bookmark, SftpPrefs};
pub use ssh_config::{parse as parse_ssh_config, HostEntry, ParsedConfig, SkipNote};
pub use tunnel::{TunnelId, TunnelKind, TunnelRecord, ADB_NODE_PORT};
pub use tunnel_presence::{
    publish as publish_tunnel_state, read_others as read_other_tunnels,
    remove_own as remove_tunnel_state, sweep as sweep_tunnel_state, OtherTunnel, RemoteTunnelState,
};
pub use vault::{
    CredentialDraft, ResolvedAuth, RoutePath, SessionDraft, TunnelDraft, Unlock, Vault,
};
