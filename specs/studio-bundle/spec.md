# StudioBundle — спецификация

## Цель
Единый CLAP-бандл `StudioBundle.clap` (мультиплагиновая фабрика CLAP) на Rust + AURA (`lx-aura` 0.18.1) + Slint,
собираемый из независимых крейтов `plugins/<author>/<plugin>` и оформленный в дизайн-системе Material OLED True Black.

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

## Дизайн (Material OLED True Black)
- Фон `#000000`; панели `#0A0A0A`/`#0E0E0E`, контур `1px #1E1E1E` (hover/active `#333333`), радиус 6–8 px.
- Текст `#EDEDED`, подписи `#737373`; цифры — JetBrains Mono.
- Энкодеры/слайдеры/графики: тонкие дуги/линии 1.5–2 px, без градиентов и теней.
- Акцент по умолчанию `#FFFFFF`; служебные цвета (точки EQ, бейджи, кривые) — cyan/indigo/amber/rose/emerald.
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
