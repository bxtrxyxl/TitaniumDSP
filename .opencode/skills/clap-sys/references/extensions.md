# clap-sys 0.6.0 — Extensions reference

Source: `clap-sys` 0.6.0 `src/ext/*.rs`, `src/ext/draft/*.rs`.

## Extension ID constants (`&CStr`)

| Module | Constant | ID |
|--------|----------|----|
| `ext::params` | `CLAP_EXT_PARAMS` | `clap.params` |
| `ext::gui` | `CLAP_EXT_GUI` | `clap.gui` |
| `ext::audio_ports` | `CLAP_EXT_AUDIO_PORTS` | `clap.audio-ports` |
| `ext::audio_ports_config` | `CLAP_EXT_AUDIO_PORTS_CONFIG` | `clap.audio-ports-config` |
| `ext::audio_ports_config` | `CLAP_EXT_AUDIO_PORTS_CONFIG_INFO` | `clap.audio-ports-config-info/1` |
| `ext::audio_ports_activation` | `CLAP_EXT_AUDIO_PORTS_ACTIVATION` | `clap.audio-ports-activation/2` |
| `ext::configurable_audio_ports` | `CLAP_EXT_CONFIGURABLE_AUDIO_PORTS` | `clap.configurable-audio-ports/1` |
| `ext::state` | `CLAP_EXT_STATE` | `clap.state` |
| `ext::state_context` | `CLAP_EXT_STATE_CONTEXT` | `clap.state-context/2` |
| `ext::note_ports` | `CLAP_EXT_NOTE_PORTS` | `clap.note-ports` |
| `ext::note_name` | `CLAP_EXT_NOTE_NAME` | `clap.note-name` |
| `ext::tail` | `CLAP_EXT_TAIL` | `clap.tail` |
| `ext::latency` | `CLAP_EXT_LATENCY` | `clap.latency` |
| `ext::render` | `CLAP_EXT_RENDER` | `clap.render` |
| `ext::thread_check` | `CLAP_EXT_THREAD_CHECK` | `clap.thread-check` |
| `ext::thread_pool` | `CLAP_EXT_THREAD_POOL` | `clap.thread-pool` |
| `ext::timer_support` | `CLAP_EXT_TIMER_SUPPORT` | `clap.timer-support` |
| `ext::log` | `CLAP_EXT_LOG` | `clap.log` |
| `ext::preset_load` | `CLAP_EXT_PRESET_LOAD` | `clap.preset-load/2` |
| `ext::remote_controls` | `CLAP_EXT_REMOTE_CONTROLS` | `clap.remote-controls/2` |
| `ext::context_menu` | `CLAP_EXT_CONTEXT_MENU` | `clap.context-menu/1` |
| `ext::param_indication` | `CLAP_EXT_PARAM_INDICATION` | `clap.param-indication/4` |
| `ext::posix_fd_support` | `CLAP_EXT_POSIX_FD_SUPPORT` | `clap.posix-fd-support` |
| `ext::track_info` | `CLAP_EXT_TRACK_INFO` | `clap.track-info/1` |
| `ext::voice_info` | `CLAP_EXT_VOICE_INFO` | `clap.voice-info` |
| `ext::surround` | `CLAP_EXT_SURROUND` | `clap.surround/4` |
| `ext::ambisonic` | `CLAP_EXT_AMBISONIC` | `clap.ambisonic/3` |
| `ext::event_registry` | `CLAP_EXT_EVENT_REGISTRY` | `clap.event-registry` |

`*_COMPAT` constants alias the `.draft/N` IDs for older hosts.

## Draft extensions (`ext::draft::*`)

`background_activation/1`, `background_progress/1`, `background_state_context/1`,
`extensible_audio_ports/1`, `flush_events/1`, `gain_adjustment_metering/0`,
`mini_curve_display/3`, `octave_number/1`, `params_origin/1`, `param_hovered/1`,
`project_location/2`, `resource_directory/1`, `scratch_memory/1`,
`transport_control/2`, `triggers/1`, `tuning/2`, `undo/4`, `undo_context/4`,
`undo_delta/4`, `webview/3`.

## Key plugin extension structs

- `clap_plugin_params` (`ext::params`): `count`, `get_info`, `get_value`,
  `value_to_text`, `text_to_value`, `flush`. Flags: `CLAP_PARAM_IS_STEPPED`,
  `PERIODIC`, `HIDDEN`, `READONLY`, `BYPASS`, `AUTOMATABLE` (+ per-note/key/
  channel/port), `MODULATABLE` (+ per-*), `REQUIRES_PROCESS`, `IS_ENUM`.
  Rescan flags: `CLAP_PARAM_RESCAN_VALUES/TEXT/INFO/ALL`; clear flags:
  `CLAP_PARAM_CLEAR_ALL/AUTOMATIONS/MODULATIONS`.
- `clap_plugin_gui` (`ext::gui`): `is_api_supported`, `get_preferred_api`,
  `create`, `destroy`, `set_scale`, `get_size`, `can_resize`,
  `get_resize_hints`, `adjust_size`, `set_size`, `set_parent`, `set_transient`,
  `suggest_title`, `show`, `hide`. Window APIs: `CLAP_WINDOW_API_WIN32`,
  `COCOA`, `UIKIT`, `X11`, `WAYLAND`.
- `clap_plugin_audio_ports` (`ext::audio_ports`): `count(plugin, is_input)`,
  `get(plugin, index, is_input, info)`. Port types `CLAP_PORT_MONO`,
  `CLAP_PORT_STEREO`; flags `CLAP_AUDIO_PORT_IS_MAIN`,
  `SUPPORTS_64BITS`, `PREFERS_64BITS`, `REQUIRES_COMMON_SAMPLE_SIZE`.
- `clap_plugin_state` (`ext::state`): `save(plugin, ostream)`,
  `load(plugin, istream)`; `clap_host_state::mark_dirty`.
- `clap_plugin_note_ports` (`ext::note_ports`), `clap_plugin_tail`
  (`ext::tail`), `clap_plugin_latency` (`ext::latency`),
  `clap_plugin_render` (`ext::render`), `clap_plugin_thread_check`
  (`ext::thread_check`), `clap_plugin_thread_pool` (`ext::thread_pool`),
  `clap_plugin_timer_support` (`ext::timer_support`),
  `clap_plugin_preset_load` (`ext::preset_load`),
  `clap_plugin_remote_controls` (`ext::remote_controls`).

## Host extension structs

Each extension module also defines `clap_host_*` (e.g. `clap_host_params` with
`rescan`, `clear`, `request_flush`; `clap_host_audio_ports` with
`is_rescan_flag_supported`, `rescan`; `clap_host_state` with `mark_dirty`).
Fetch via `clap_host::get_extension(host, CLAP_EXT_*.as_ptr())`.
