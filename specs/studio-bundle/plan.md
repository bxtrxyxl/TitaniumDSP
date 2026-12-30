# StudioBundle — план

## Архитектура
- `crates/dsp-core` — примитивы: half-band оверсэмплер (2x/4x/8x), DC-blocker, биквады, delay line, LFO,
  функции шейпинга, M/S, утилиты дизеринга/квантования. Без аллокаций в `process`-методах.
- `crates/ui-oled` — Slint-библиотека `@oled` в стиле Ghost Precision: `OledTheme` (токены `T`),
  `OledPanel`, `OledEncoder` (вертикальный драг, Shift-fine, двойной клик — сброс), `OledSlider`, `OledToggle`,
  `OledButton`, `OledSegmented`, `OledTopBar`, `OledSettingsButton`, `OledSettingsOverlay` (слайдер UI SCALE
  75/100/125 %), `OledLed`, `OledMeter`, `OledEq` / `OledEqDot`, `OledValue`, `OledBadge`, `OledHeader`,
  `PluginFooter`; build-helper `ui_oled::compile("ui/main.slint")`.
- `crates/bundle-entry` — cdylib `studio_bundle` с собственной `clap_entry`; агрегирует `clap_factory()` каждого плагина
  (каждый вызывает `aura::clap::get_factory::<Plugin>`), единый `clap.plugin-factory`.
- `plugins/<author>/<plugin>` — rlib: `PluginLogic`, `#[derive(Params)]`, Slint UI, unit-тесты, `clap_factory()`.
- `tools/analyzer` — Python (uv): VST3-хост через `pedalboard`, замеры АЧХ/ФЧХ, THD, огибающих, статических кривых.
- `tools/bundle-sync` — Rust CLI: GitHub Releases `latest` → атомарная замена `StudioBundle.clap` (temp + rename),
  целевая папка по умолчанию `C:\Program Files\Common Files\CLAP` (её сканирует FL Studio), fallback/override `--dest`.
- `scripts/` — `fork-plugin.ps1`, `setup-github.ps1` (branch protection через `gh api`), `setup-clap-dir.ps1` (одноразовая выдача прав).

## Варианты и выбор
1. Один cdylib на плагин + внешний загрузчик — не подходит: нужен единый `.clap`.
2. Форк AURA с multi-plugin фабрикой — лишняя поддержка; проще обернуть публичный `aura::clap::get_factory::<L>`.
3. **Выбрано:** `bundle-entry` агрегирует single-plugin фабрики AURA; плагины — независимые rlib-крейты.

## Риски
- AURA `get_factory` возвращает фабрику с `get_plugin_count = 1`; агрегатор индексирует сумму и пробрасывает `create_plugin`
  по очереди. Проверка: unit-тест `bundle-entry` + `clap-validator`.
- Разные `clap_id` обязаны быть уникальны; тест уникальности в `bundle-entry`.
- wgpu/FemtoVG увеличивает время первой сборки и размер; при проблемах переключаемся на `backend-femtogl-gl`.
- Точное совпадение с проприетарными алгоритмами (Valhalla, soothe2, Ozone) недостижимо; критерий — метрическая близость.

## Этапы
- **Этап 0 (сделано в этой сессии):** каркас репозитория, CI, CODEOWNERS, AGENTS/CLAUDE, `fork-plugin`, `bundle-sync`,
  `analyzer`, `dsp-core`, `ui-oled`, `bundle-entry`; первые простые плагины: `khs-stereo`, `khs-bitcrush`, `khs-distortion`.
- **Этап 0.5 (сделано):** перевод `@oled` и всех трёх плагинов на Ghost Precision
  (`design/oled-concepts/01-ghost-precision.slint`): токены, компоненты, `OledTopBar` + оверлей настроек со слайдером
  масштаба `UI SCALE` на `LxSlintEditor` + `UiZoom` (75/100/125 %); размеры редакторов Bitcrush.T 656×246,
  Distortion.T 720×298, kHs Stereo 520×244.
- **Этап 1:** остальные простые kHs (Shaper, Phaser, Chorus, Flanger, Ensemble, Limiter, Compressor, Pitch Shifter,
  Tape Stop, Reverser, Convolver), Fresh Air, MicroShift.
- **Этап 2:** Ozone 12 по модулям (кроме Maximizer), RX 11 модули, Cramit PE, Pro-C 2, Pro-L 2, Pro-Q 4.
- **Этап 3:** уникальные/тяжёлые: Valhalla (Room/VintageVerb/Shimmer/Delay), Decapitator, EchoBoy, Crystallizer, Blackhole,
  RC-20, Cassette, VTM, Saturn 2, ShaperBox 3, Thermal, Portal, autochroma/Chroma, soothe2, Auto-Tune Pro, Gross Beat/Pitch Shifter.
- **Позже:** синтезаторы; VST3-сборка; кастомизация темы (акцент/фон/контраст), синхронизация кадров с дисплеем.
