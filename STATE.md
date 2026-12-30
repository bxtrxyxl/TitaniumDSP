# STATE — StudioBundle

Обновлено: 2026-12-31

## Сделано
- Фаза 1: аудит системы (VST3 149 файлов, VST2 62, CLAP 0), список плагинов согласован по скрину.
- Фаза 2: каркас репозитория `C:\Users\nikit\Projects\studio-bundle`, воркспейс, `dsp-core`, `ui-oled`,
  `bundle-entry`, `tools/analyzer` (Python/uv + pedalboard), `tools/bundle-sync`, CI, CODEOWNERS,
  `fork-plugin`, `AGENTS.md`/`CLAUDE.md`, спецификации.
- Фаза 3 (первые три плагина):
  - `khs-stereo`: M/S width/mid, equal-power pan, bypass, 5 unit-тестов; совпадение с референсом.
  - `khs-bitcrush`: ZOH + 2^(bits−1) quantization + TPDF dither + 12th-order Butterworth ADC/DAC LP
    (blend по quality), 5 тестов.
  - `khs-distortion`: 6 шейперов, drive/bias/spread/dynamics/mix/DC filter, 4x oversampling, 5 тестов.
  - Референсы сняты и сохранены: `tools/analyzer/references/{khs-stereo,khs-bitcrush,khs-distortion}/default.json`.
- Патч `vendor/lx-aura-clap` (через `[patch.crates-io]`): per-plugin кэш CLAP-расширений по `TypeId`
  вместо общих `static OnceLock` в generic-функциях — без него все плагины бандла получали фабрику
  первого. Описание: `vendor/lx-aura-clap/STUDIOBUNDLE-PATCH.md`.
- Фаза 4 (компактный UI-редизайн, пилот на двух плагинах):
  - `crates/ui-oled`: уплотнены `OledEncoder` (66×84), `OledSlider` (h 32), `OledToggle` (h 24),
    `OledButton` (h 24), `OledHeader` (h 32), `PluginFooter` (h 24); `font-value` 11px.
  - Добавлены `OledTopBar` (название + Bypass + шестерёнка настроек), `OledSettingsButton` и
    `OledSettingsOverlay` (описание, автор, версия, FORK-бейдж с origin); экспортированы из `@oled`.
  - `khs-bitcrush` → отображаемое имя `Bitcrush.T`, редактор 560×190; `khs-distortion` → `Distortion.T`,
    580×211. Метаданные/FORK убраны из основного экрана, Bypass — в шапку. `clap_id`/`vst3_id` без изменений.
  - `khs-stereo` не переделывался, продолжает собираться со старыми `PluginFooter`/`OledHeader`.
- Проверки:
  - `cargo test --workspace`: 37 тестов, 0 failed.
  - `cargo build --profile release-plugin -p bundle-entry`: `dist/StudioBundle.clap` (22 112 768 байт),
    3 плагина: `com.bxtrxyxl.studio.{khs-stereo,khs-bitcrush,khs-distortion}`.
  - `clap-validator validate dist/StudioBundle.clap`: 118 тестов, 90 passed, 28 skipped, 0 failed.
  - `slint-viewer` 1.19.1 (установлен в `~/.cargo/bin`): скриншоты main и settings-оверлея обоих плагинов
    проверены визуально (`%TEMP%\opencode\ui-preview`).
  - `bundle-sync --from dist/StudioBundle.clap --dest <temp>`: установка и проверка PE/`clap_entry` ок.

## Инструменты на машине
- rustc/cargo 1.100.1, git 2.56.1, gh 2.108.0 (авторизован как `bxtrxyxl`), clap-validator 0.4.2 (fork lxndrbe, rev f806eba).
- Python 3.10 + uv; analyzer использует Python 3.14 + pedalboard 0.9.26 + numpy.
- Системная папка `C:\Program Files\Common Files\CLAP` создана через `scripts/setup-clap-dir.ps1` (админ),
  пользователь `NIKITA\nikit` имеет Modify; `StudioBundle.clap` установлен через `bundle-sync` (21 939 200 байт).

## В работе / следующие шаги
- GitHub-репозиторий: https://github.com/bxtrxyxl/TitaniumDSP (public), remote `origin`.
  Ветка `feat/bxtrxyxl/initial-bundle` запушена, PR #1 открыт (base `main`).
- Пользователю показан компактный стиль `Bitcrush.T`/`Distortion.T`; после одобрения перенести его
  и settings-оверлей на `khs-stereo` и остальные новые плагины.
- Проверить загрузку `StudioBundle.clap` и UI в FL Studio 2025 (GUI; пользователь выбрал режим «фон, без управления»).
- Следующая волна kHs: Shaper, Phaser, Chorus, Flanger, Ensemble, Limiter, Compressor.

## Открытые вопросы / известные приближения
- `khs-distortion`: `spread` и `dynamics` на крайних значениях — приближения; `Quantize` — чистый
  2-bit квантователь (референс ведёт себя ближе к sample-rate reduction, fundamental 0.195 на +12 дБ).
- `khs-bitcrush`: ADC/DAC — 12-порядковый Butterworth на `rate/2`; параметр Rate в UI нормализован.
- Проверить загрузку `StudioBundle.clap` в FL Studio 2025 после установки в системную CLAP-папку.
- Согласовать список плагинов второй волны после первых трёх.
