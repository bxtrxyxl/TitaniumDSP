# clap-sys 0.6.0 — Events & process reference

Source: `clap-sys` 0.6.0 `src/events.rs`, `src/process.rs`, `src/audio_buffer.rs`.

## Process

```rust
#[repr(C)]
pub struct clap_process {
    pub steady_time: i64,
    pub frames_count: u32,
    pub transport: *const clap_event_transport,
    pub audio_inputs: *const clap_audio_buffer,
    pub audio_outputs: *mut clap_audio_buffer,
    pub audio_inputs_count: u32,
    pub audio_outputs_count: u32,
    pub in_events: *const clap_input_events,
    pub out_events: *const clap_output_events,
}
```

Statuses (`clap_process_status = i32`):
`CLAP_PROCESS_ERROR = 0`, `CONTINUE = 1`, `CONTINUE_IF_NOT_QUIET = 2`,
`TAIL = 3`, `SLEEP = 4`.

`clap_audio_buffer`: `data32: *mut *mut f32`, `data64: *mut *mut f64`,
`channel_count`, `latency`, `constant_mask`.

## Event header

```rust
#[repr(C)]
pub struct clap_event_header {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub type_: clap_event_type,
    pub flags: u32,
}
pub const CLAP_CORE_EVENT_SPACE_ID: u16 = 0;
pub const CLAP_EVENT_IS_LIVE: u32 = 1 << 0;
pub const CLAP_EVENT_DONT_RECORD: u32 = 1 << 1;
```

## Event types (`clap_event_type = u16`)

| Constant | Value | Struct |
|----------|-------|--------|
| `CLAP_EVENT_NOTE_ON` | 0 | `clap_event_note` |
| `CLAP_EVENT_NOTE_OFF` | 1 | `clap_event_note` |
| `CLAP_EVENT_NOTE_CHOKE` | 2 | `clap_event_note` |
| `CLAP_EVENT_NOTE_END` | 3 | `clap_event_note` |
| `CLAP_EVENT_NOTE_EXPRESSION` | 4 | `clap_event_note_expression` |
| `CLAP_EVENT_PARAM_VALUE` | 5 | `clap_event_param_value` |
| `CLAP_EVENT_PARAM_MOD` | 6 | `clap_event_param_mod` |
| `CLAP_EVENT_PARAM_GESTURE_BEGIN` | 7 | `clap_event_param_gesture` |
| `CLAP_EVENT_PARAM_GESTURE_END` | 8 | `clap_event_param_gesture` |
| `CLAP_EVENT_TRANSPORT` | 9 | `clap_event_transport` |
| `CLAP_EVENT_MIDI` | 10 | `clap_event_midi` |
| `CLAP_EVENT_MIDI_SYSEX` | 11 | `clap_event_midi_sysex` |
| `CLAP_EVENT_MIDI2` | 12 | `clap_event_midi2` |

Note expressions: `CLAP_NOTE_EXPRESSION_VOLUME/PAN/TUNING/VIBRATO/EXPRESSION/
BRIGHTNESS/PRESSURE`.

Transport flags: `CLAP_TRANSPORT_HAS_TEMPO`, `HAS_BEATS_TIMELINE`,
`HAS_SECONDS_TIMELINE`, `HAS_TIME_SIGNATURE`, `IS_PLAYING`, `IS_RECORDING`,
`IS_LOOP_ACTIVE`, `IS_WITHIN_PRE_ROLL`.

## Event lists

`clap_input_events` / `clap_output_events` hold `ctx: *mut c_void` plus
`size` / `get` (input) and `try_push` (output) function pointers. Events are
read by header size + type; cast to the concrete struct only after checking
`header.type_` and `header.size`.

## Rules

- Never allocate or lock while iterating events in `process`.
- `time` is in frames relative to the start of the process block.
- Output events must be pushed only if `out_events` is non-null.
- `clap_event_param_value.value` is normalized `0..1` (plain values come from
  the params extension mapping).
