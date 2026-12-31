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
- Фаза 5 (стандарт Ghost Precision, `design/oled-concepts/01-ghost-precision.slint`):
  - `crates/ui-oled`: `theme.slint` переписан на токены 01 (`bg/outline/outline-hi/text/muted/faint/ghost/dial/dial-hi/accent/svc-*/r-lg/r-md/r-sm/sans/mono`);
    компоненты `OledEncoder` (вертикальный драг, Shift-fine, двойной клик — сброс), `OledSlider`, `OledToggle`,
    `OledButton`, `OledPanel`, `OledSegmented` (единый трек + белая пилюля), `OledLed`, `OledMeter`, `OledEq`/`OledEqDot`,
    `OledTopBar` (статус LED + `ACTIVE`/`BYPASSED`), `OledSettingsOverlay` (слайдер `UI SCALE`). Экспортированы из `@oled`.
  - Все три плагина переведены на Ghost Precision: `Bitcrush.T` 656×246, `Distortion.T` 720×298, `kHs Stereo` 520×244;
    Bypass затемняет контент (0.35, 200 ms), метаданные/FORK — только в оверлее настроек.
  - Масштаб UI 75/100/125 %: `LxSlintEditor::new_with_zoom` + `UiZoom` + `apply_ui_zoom` + host `request_resize`,
    `p-scale-step` синхронизируется между Slint и Rust.
  - Обновлены `AGENTS.md`/`CLAUDE.md`, `.opencode/skills/{slint,studio-bundle-plugin}/SKILL.md`,
    `specs/studio-bundle/{spec,plan,tasks}.md`.
- Проверки:
  - `cargo test --workspace`: 37 тестов, 0 failed.
  - `slint-viewer` 1.19.1: скриншоты всех трёх плагинов (обычный вид, settings-оверлей, bypass) проверены
    визуально (`%TEMP%\opencode\oled-previews`).
  - `cargo build --profile release-plugin -p bundle-entry`: `dist/StudioBundle.clap` (22 618 624 байт),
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
- Пользователю показан стандарт Ghost Precision (все три плагина + оверлей настроек с `UI SCALE`); при принятии
  продолжать новые плагины в этом стиле.
- Проверить загрузку `StudioBundle.clap` и UI в FL Studio 2025 (GUI; пользователь выбрал режим «фон, без управления»).
- Следующая волна kHs: Shaper, Phaser, Chorus, Flanger, Ensemble, Limiter, Compressor.

## Ночная волна 2026-12-31 (ветка feat/bxtrxyxl/initial-bundle)
- `Stereo.T`: kHs Stereo переименован (display name/UI/NOTES; `clap_id`/`vst3_id` стабильны).
- `tools/analyzer/probe.py`: добавлены команды freq/harm/ir/burst/track/mod, `@raw`-значения,
  сопоставление valid_values по числу, замена unicode-минуса.
- `Limiter.T` (`plugins/bxtrxyxl/khs-limiter`): модель kHs Limiter (2 ms lookahead `W = round(2 ms·sr)`,
  latency `W − 1`, сглаживание атаки smoothstep в коэффициенте ослабления A, экспоненциальный релиз
  с half-life = release ms, стерео-линковка по max(|L|,|R|), input/output gain в dB). Замеры:
  `tools/analyzer/references/khs-limiter/` (+ `limiter_warm.py` для тёплых трейсов). 11 unit-тестов
  (расхождение с референсом: step < 0.001, sine100 release 23 → 0.002, release 500 → 5·10⁻⁵,
  release 1 → 0.15). UI Ghost Precision 620x252 с UI SCALE 75/100/125 %. `cargo test --workspace`,
  release-plugin сборка и `clap-validator` (0 failed) пройдены.
- `Compressor.T` (`plugins/bxtrxyxl/khs-compressor`): стерео-линкованный компрессор с режимами
  RMS/Peak/Fast. Замеры kHs Compressor: `tools/analyzer/references/khs-compressor/` (static.json,
  modes.json, dynamics.json, bursts.json; генератор `tools/analyzer/compressor_refs.py`).
  Модель: `slope = 1/ratio − 1` (`Inf:1` → −1), авто-makeup `0.01·makeup·slope·threshold`,
  детектор по max(|L|,|R|), детектор/портamento: Peak — envelope 2.75/72.24 ms + гейн-смувер
  1.747·A / 0.555+1.244·R; Fast — instant attack + 72.4 ms release + 1.208·A^1.099 /
  3.133+1.183·R; RMS — one-pole по x² 71 ms + 0.5+1.65·A / 1.25+1.26·R; latency 0. Подгонка:
  ≤0.10 dB (Peak), ≤0.08 (RMS), ≤0.14 (Fast) на DC-шагах, ≤0.04 dB на 14 волновых формах.
  Допуски тестов: 0.08–0.30 dB. UI Ghost Precision 620x286 с UI SCALE 75/100/125 %.
  8 unit-тестов; `cargo test --workspace`, release-plugin сборка и `clap-validator`
  (148 passed, 0 failed, 44 skipped) пройдены.
- `Shaper.T` (`plugins/bxtrxyxl/khs-shaper`): Hold/Mirror/Repeat wavefolder (kHs Shaper). Замеры:
  `tools/analyzer/references/khs-shaper/` (static, linear, nonlinear, filter, behavior; генератор
  `tools/analyzer/shaper_refs.py`). Модель: `u = 10^(drive/20)·x` (drive −6.02…+20 dB непрерывный,
  у референса шаг 0.026 dB), фолдер с периодом `P = 1.00125587` и клипом `±Wc = ±(1−B)/G0`
  (`B = 2⁻¹³`, `G0 = 0.99874574`), 4× оверсэмплинг 255-тапным Kaiser-sinc (`fc = 22.5 кГц`),
  `WET_FIR` 192 тапа (компенсация ЛАХ/ФЧХ wet-тракта, 10 Гц…21 кГц ≤0.0086 дБ/0.31°), `DRY_FIR`
  290 тапов (98 задержки + 192 компенсации; ≤23 кГц ≤0.0005 дБ/0.26°), latency 101, mix
  `(1−m)·dry + m·wet`, опциональный пост-микс HPF 30 Гц (RBJ Q 0.7071), bypass — точный passthrough,
  тишина → нули. 8 unit-тестов (статика, линейный отклик, гармоники, DC-фильтр, поведение, стерео,
  сглаживание). UI Ghost Precision 620x286 с UI SCALE 75/100/125 %. `cargo test --workspace`,
  release-plugin сборка и `clap-validator` (177 passed, 0 failed, 52 skipped) пройдены.
  Известные приближения: Repeat 1 кГц (алиасинг пилы, 0.032/3°), спад wet выше 21.5 кГц,
  cold-start референса.
- `Phaser.T` (`plugins/bxtrxyxl/khs-phaser`): 1–7 каскадных RBJ allpass-биквадов (Q = 1/√2,
  c0 = (1−α)/(1+α), c1 = −2cos ω0/(1+α)), mix `(1−m/2)x + (m/2)AP^N`, треугольный LFO в
  лог-частоте (впадина в фазе 0), `fc = min(cutoff·exp(0.027608·depth·T), 0.49·SR)`, правый канал
  ведёт на `1.8°·spread`, фаза копится в f64 (f32-аккумулятор уплывал на 0.3° за 3.6 с), LFO
  свободно бежит в тишине, bypass/mix0 — точный passthrough, latency 0. Замеры:
  `tools/analyzer/references/khs-phaser/` (params/static/lfo/behavior; генератор
  `tools/analyzer/phaser_refs.py`). Подгонка: импульс `h[0..24]` ≤6.1e-7, комплексный отклик
  ≤8.2e-4, LFO-амплитуда 0.027608·depth (0.42 % уже 4·ln2/100), фаза 0.00°, ошибка fc ≤4e-4.
  8 unit-тестов. UI Ghost Precision 620x286 (OledSegmented ORDER 1..7, 5 энкодеров) с UI SCALE
  75/100/125 %. `cargo test --workspace`, release-plugin сборка и `clap-validator`
  (206 passed, 0 failed, 60 skipped) пройдены. Приближение: cold-start rate-рамп референса
  (фазовый сдвиг при загрузке с не-дефолтным rate) не моделируется; смувер rate 75 мс.
- `Chorus.T` (`plugins/bxtrxyxl/khs-chorus`): 2/3-тапный модулируемый delay (kHs Chorus).
  Замеры: `tools/analyzer/references/khs-chorus/` (params/static/lfo/behavior; генератор
  `tools/analyzer/chorus_refs.py`). Модель: LFO `θ(n) = 2π·rate·n/SR` (f64, старт 0),
  `d = base + 1 + A(1 + sin(θ+ψ))` с `A = depth/2` в сэмплах, чтение Catmull-Rom 4 тапа.
  taps 2: dry `1−m/2`, g `0.5m`, ψ_R = π·spread/100; taps 3: dry `1−m`, g `0.6m`, голоса
  A/B/C на базах `0 / 0.5·delay / delay` с ψ `0 / +120° / −120°`, spread только переключает
  гейны B (R) и C (L). Своя линия задержки на канал (pow2 ≥ 200 ms), bypass passthrough,
  latency 0, LFO free-run в тишине. Смуверы: delay log(20), rate log(75), depth/spread/mix exp(20).
  Тесты 8 passed (static rows tol 2e-3 / 2e-2 при delay 100, max-delay centroid/area,
  lfo cycles с t3_cycle_67.5 tol 5e-2 из-за перекрытия окон, behavior, silence split,
  smoothing, block split). Приближения: cold-start рамп и LFO timing wander референса
  (до ~2 сэмплов при depth 100) не воспроизводятся. UI Ghost Precision 620x286 (TAPS 2/3,
  5 энкодеров) с UI SCALE 75/100/125 %. `cargo test --workspace`, release-plugin сборка и
  `clap-validator` (235 passed, 0 failed, 68 skipped) пройдены.
- `Flanger.T` (`plugins/bxtrxyxl/khs-flanger`): модулируемый дробный delay (kHs Flanger) с
  опциональным Hilbert-режимом Scroll. Замеры: `tools/analyzer/references/khs-flanger/`
  (params/static/lfo/behavior; генератор `tools/analyzer/flanger_refs.py`). Модель:
  `D = delay·SR/1000 − 1`, 33-тапное ядро `h(m; f)` (куб. полином по f над Hann-sinc
  32-точечной таблицей, `f < 0` — веса от |f|, смещения зеркалятся); LFO
  `d = D + A(1 + sin(phase − 16w + ψ))`, `A = depth/2·SR/1000`, `ψ_L/R = ∓(π/2)·spread/100`;
  mix `cos/sin(π/4·m)`; feedback `g = fb/100`, кольцо `x + g·wet_raw` (wet читается до
  записи). Scroll: вход после задержки → пара Гильберта A/B (Olli Niemitalo, `y = c·x − x₂ +
  c·y₂`, 4 секции, H1 = +z⁻¹), dry `cos(α+rot)·A + sin(α+rot)·B`, α = (offset ∓ 90°·s)/2,
  wet по компонентным кольцам с `cos/sin(β−rot)`, β = −α − 8.657°, motion: rot += π·motion/SR
  (dry +0.5·motion Гц, wet −0.5·motion Гц). Latency 32 (референс заявляет 16), bypass =
  задержанный вход, в тишине смуверы/phase/rot идут, кольца и Hilbert обнуляются.
  Смуверы: delay log(20), rate log(75), depth/offset/motion/feedback/spread/mix exp(20).
  Тесты 12 passed: static rows (tol 2e-3), lfo cycles (72 строки, tol 1e-2), behavior
  (bypass/silence/stereo/linearity), scroll rotation grid (12 точек), motion, feedback
  (эхо 1..10, mag `g^(k−1)` ±0.02, угол k=1 −8.657° ±0.1°, дрейф референса −4.33°/pass
  k≥2 — допуск 4.6·(k−1)+0.5°), Hilbert quadrature, silence split, smoothing, block split,
  defaults. Приближения: дисперсия пары Гильберта, дрейф feedback −4.33°/pass, cold-start,
  аномальные «пропавшие» эхо референса (delay 5–10 + depth 8–10), pre-ringing delay < 0.35 мс,
  latency 32 vs 16. UI Ghost Precision 620×428 (SCROLL Off/On, 8 энкодеров в 2 ряда) с UI
  SCALE 75/100/125 %. `cargo test --workspace`, release-plugin сборка и `clap-validator`
  (264 passed, 0 failed, 76 skipped) пройдены.
- `Ensemble.T` (`plugins/bxtrxyxl/khs-ensemble`): 2..16 голосов модулируемой задержки (kHs Ensemble).
  Замеры: `tools/analyzer/references/khs-ensemble/` (params/static/lfo/behavior; генератор
  `tools/analyzer/ensemble_refs.py`). Модель: `d_v(t)` ±15 мс (Sine 15·sin, Symmetric
  `±13.5·Q_sym/M`, Random `15·Q_rnd/M`, Q — 4-компонентные суммы синусов; rate
  `Sine 0.0406+0.7794u²`, `Sym 0.08+1.10u²`, `Random 0.12+0.45u²` Гц, `u = detune/100`),
  фазы/сдвиги голосов привязаны к cold-таблицам; pan `g_L = √2·cos(π/4(1−s·p_v))`,
  `g_R = √2·sin(...)`, таблица `+--+-+-+-+-+-+-+`, при нечётном V голос 1 в центре;
  `wet = (1/√V)·Σ g·tap`, 16-tap Blackman-Harris windowed sinc R=8 (таблица 1025 строк),
  `y = (1−m)·x_delayed + m·wet`, latency `round(15 ms·SR)+10` (730 @48k, ref 722), bypass —
  точный задержанный вход, в тишине смуверы/фаза идут. Подгонка: cold-пики ±2 сэмпла,
  |амплитуда| ±0.05, spread-строки ±0.05, LFO p2p/rms Sine≥50 ±12 %, Sym/Rnd ±20 %,
  RMS-отношения ±0.08. 9 unit-тестов. UI Ghost Precision 620×286 с UI SCALE 75/100/125 %.
  `cargo test --workspace`, release-plugin сборка и `clap-validator` (293 passed, 0 failed,
  84 skipped) пройдены. Приближения: форма ядра референса (полярность пика, длинный хвост),
  точные траектории Random/Symmetric, cold-start.

## Открытые вопросы / известные приближения
- `khs-distortion`: `spread` и `dynamics` на крайних значениях — приближения; `Quantize` — чистый
  2-bit квантователь (референс ведёт себя ближе к sample-rate reduction, fundamental 0.195 на +12 дБ).
- `khs-bitcrush`: ADC/DAC — 12-порядковый Butterworth на `rate/2`; параметр Rate в UI нормализован.
- Проверить загрузку `StudioBundle.clap` в FL Studio 2025 после установки в системную CLAP-папку.
- Согласовать список плагинов второй волны после первых трёх.
