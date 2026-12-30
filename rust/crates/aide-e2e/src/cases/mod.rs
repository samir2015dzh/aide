//! The tests, a file for each subject. build.rs makes the table of them.

pub mod accountusage;
pub mod acp;
pub mod acpoptions;
pub mod acpquota;
pub mod acpsetmode;
pub mod acpsetmodel;
pub mod agentchecks;
pub mod agentcli;
pub mod agentcontrol_284;
pub mod agentdefaults;
pub mod agentpause;
pub mod agentupdate;
pub mod agentupdatecaller;
pub mod agysessions;
pub mod aidedstatus;
#[cfg(unix)]
pub mod android;
pub mod android_autoresume293;
pub mod android_background276;
pub mod android_effort;
pub mod android_receipts277;
pub mod android_rollback310;
pub mod antigravity_models;
pub mod antigravitycheck;
pub mod antigravityinstall;
pub mod applogin;
pub mod apppreview;
#[cfg(unix)]
pub mod attention;
pub mod auth;
pub mod automations;
pub mod background276;
pub mod batch205_219;
pub mod batch_253_269;
pub mod batche;
#[cfg(unix)]
pub mod batchj_login;
pub mod botdirections_297;
pub mod chains;
pub mod chaos;
pub mod claudedesktop;
pub mod claudemodes;
pub mod claudenative;
pub mod claudeusage;
pub mod codexthreads;
pub mod codexusage;
pub mod compaction292;
pub mod config;
pub mod continue_on;
pub mod customagent;
#[cfg(unix)]
pub mod deadlink;
pub mod deepseekparity;
pub mod desktop;
pub mod direct_202;
pub mod dsh_bridge;
pub mod dsh_bridge283;
pub mod dsh_mesh;
pub mod dsh_offline307;
pub mod dsh_real;
pub mod dsh_sessions;
pub mod dsh_sidebar;
pub mod dsh_tidy_317;
pub mod dshmodels;
pub mod dshnative;
#[cfg(target_os = "linux")]
pub mod dshnative_linux;
pub mod dshpresets;
pub mod erase;
pub mod evilrelay;
#[cfg(unix)]
pub mod health;
pub mod held;
pub mod hooks_281;
pub mod hooks_297;
pub mod insights;
pub mod latency;
pub mod lifecycle;
#[cfg(unix)]
pub mod link;
pub mod linux_servers;
pub mod local;
pub mod localonly;
#[cfg(unix)]
pub mod longsession308;
pub mod machine_exec;
pub mod machinenames;
pub mod machineonly;
pub mod mailable;
pub mod mcp;
pub mod mcp_attach;
pub mod mcp_descriptions;
#[cfg(target_os = "linux")]
pub mod memguard_linux;
pub mod messages;
pub mod messages_real;
#[cfg(unix)]
pub mod mobile;
pub mod nocap;
#[cfg(unix)]
pub mod offline_unix;
pub mod output;
pub mod outputs;
pub mod owner239;
pub mod ownersession;
pub mod personas;
pub mod pinned_295;
pub mod ports;
pub mod profiles;
pub mod projectagents;
pub mod projectmerge298;
pub mod projectname;
pub mod push;
pub mod push_281;
pub mod question;
pub mod quota293;
pub mod quotawarm278;
pub mod ratelimit;
pub mod receipts277;
pub mod relay239;
pub mod relay_image;
#[cfg(unix)]
pub mod relaylimits309;
pub mod relayonly;
pub mod reliability;
#[cfg(unix)]
pub mod relogin;
pub mod remotesetup;
pub mod replica;
pub mod repo;
pub mod restart_queued;
pub mod retryinterrupt;
pub mod revoke;
pub mod rollback;
pub mod rooms_159;
pub mod rooms_239;
pub mod roster;
pub mod scenario;
pub mod screens;
pub mod sessionlist;
pub mod sessionrefs;
pub mod shadow_and_chat;
pub mod share295_296;
pub mod slowstart;
pub mod stall;
pub mod startdefaults;
pub mod steer302;
pub mod steererror;
#[cfg(unix)]
pub mod stuckwrite;
pub mod survey;
pub mod title;
pub mod titles292;
pub mod unfinished_306;
pub mod unseen_285;
pub mod updates;
pub mod upgrade;
pub mod weaknet;
#[cfg(windows)]
pub mod windows_install;
#[cfg(unix)]
pub mod work;
pub mod workspace_requests;
pub mod workspace_roots;
pub mod worktree_base;
pub mod worktree_resume;
