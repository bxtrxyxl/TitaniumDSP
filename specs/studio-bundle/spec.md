# StudioBundle — спецификация

## Цель
Единый CLAP-бандл `StudioBundle.clap` (мультиплагиновая фабрика CLAP) на Rust + AURA (`lx-aura` 0.18.1) + Slint,
собираемый из независимых крейтов `plugins/<author>/<plugin>` и оформленный в дизайн-системе Ghost Precision
(эталон: `design/oled-concepts/01-ghost-precision.slint`).

## Авторы и права
- Активные авторы на старте: `bxtrxyxl` (GitHub `@bxtrxyxl`). Папка второго автора добавляется позже.
- `plugins/<author>/*` принадлежит только этому автору (`.github/CODEOWNERS` + branch protection).
- Чужой плагин не редактируется напрямую: `scripts/fork-plugin.ps1` копирует его в `plugins/<me>/<forked>`,
  переименовывает crate, CLAP ID (`com.bxtrxyxl.studio.<slug>`), отображаемое имя и помечает `forked_from`.
- В метаданных CLAP `vendor` = автор, в футере UI — автор, версия и бейдж FORK (если форк).

## Формат
- Один `.clap` = одна `clap_entry` + одна фабрика, перечисляющая все плагины из `crates/bundle-entry`.
- Каждый плагин — отдельный rlib-крейт, регистрируемый в `bundle-entry` (агрегация single-plugin фабрик AURA).
- VST3 — опционально позже (AURA `export_vst3!` per-plugin), в единый бандл не входит.

## Real-Time & Low-CPU
- В `process()`: без аллокаций, мьютексов, I/O, логов, паник.
- Все параметры читаются через AURA-смуверы (`smooth = "exp(...)"`/`"linear(...)"`); ручные смуверы для внутренних величин.
- Нелинейные обработки (сатураторы, дисторшн) — 4x/8x оверсэмплинг (half-band FIR каскад в `dsp-core`).
- GUI ↔ DSP — только lock-free (атомики/`rtrb`/`ringbuf`), буферы выделяются в `init/reset`.
- Тишина на входе → auto-bypass DSP (счётчик тишины), FTZ/DAZ обеспечивает AURA; Slint-анимации не запускаются без данных
  (нет бесконечных `Timer`, перерисовка по изменению параметров/данных).

## Дизайн (Ghost Precision)
- Фон `#000000`; панели прозрачные с контуром `1px rgba(255,255,255,0.16)` (hover/active `0.36`), радиусы `14/10/7 px`.
- Серыми остаются только корпуса крутилок `#141414` (обод `#2E2E2E`); текст `#F2F2F2`, muted `0.52`, faint `0.24`,
  ghost `0.06`; шрифты Noto Sans и JetBrains Mono.
- Декоративные градиенты и тени запрещены; допустимы функциональный белый тинт под кривой EQ (`0.18 → 0.055 → 0`)
  и зонный градиент метра (lime → amber → red).
- Служебные цвета только по смыслу (зоны метра, точка EQ и её readout, статус ACTIVE/BYPASSED): red `#FF2D2D`,
  amber `#FFB300`, lime `#AAFF00`, cyan `#00E5FF`, violet `#B16BFF`, pink `#FF3EA5` (6-я полоса EQ); без легенд.
- Анимации только декларативные (`animate` на изменение свойства), без таймеров и постоянных анимаций; сегментированный
  переключатель — единый трек и одна белая пилюля (передний край 100 ms, хвост 145 ms с мягким overshoot).
- UX: двойной клик — сброс, `Shift + drag` — точная подстройка, живой readout, Bypass плавно затемняет контент
  (`opacity 0.35`, 200 ms) и показывает LED + `ACTIVE`/`BYPASSED`; автор/версия/FORK — только в оверлее настроек.
- В оверлее настроек каждого плагина — минимум слайдер масштаба UI `75/100/125 %` (`LxSlintEditor` + `UiZoom` +
  `apply_ui_zoom` / `request_resize`).
- В будущем: выбор акцента, фона и контраста; кадры синхронизируются с частотой дисплея (60/120 Гц) с idle-оптимизацией.

## Плагины (только не зачёркнутые на скрине + kHs Reverser)
Эффекты: autochroma, Chroma, Portal, RX 11 De-ess / Spectral De-noise / Voice De-noise, Thermal, Transient Processor,
Blackhole, Crystallizer, Decapitator, EchoBoy, MicroShift, Cassette, Fresh Air, kHs Tape Stop, RC-20 Retro Color,
ShaperBox 3, ValhallaDelay, kHs Bitcrush, kHs Distortion, kHs Shaper, Saturn 2, Virtual Tape Machines, Cramit PE,
kHs Compressor, kHs Limiter, Pro-C 2, Pro-L 2, soothe2, Pro-Q 4, Ozone 12 (по модулям, кроме Maximizer),
kHs Chorus, kHs Ensemble, kHs Flanger, kHs Phaser, Auto-Tune Pro, kHs Pitch Shifter, ValhallaRoom, ValhallaShimmer,
ValhallaVintageVerb, kHs Convolver, kHs Stereo, Gross Beat, Pitch Shifter, kHs Reverser.

## Критерии приёмки
- `cargo test --workspace` зелёный; `clap-validator validate StudioBundle.clap` без ошибок.
- Для каждого плагина: замеры референса (`tools/analyzer`) и тесты модели (АЧХ/ФЧХ, THD, огибающая, статические кривые).
- `StudioBundle.clap` собирается в CI и публикуется в GitHub Release `latest`; `bundle-sync` атомарно обновляет файл.
