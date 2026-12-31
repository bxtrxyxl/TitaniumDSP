# StudioBundle — задачи

## Фаза 2 — инфраструктура
- [x] Git-репозиторий и Cargo Workspace
- [x] `crates/dsp-core`: оверсэмплер, DC-blocker, шейперы, M/S, тесты
- [x] `crates/ui-oled`: тема Ghost Precision и компоненты `@oled` + build helper
- [x] `crates/bundle-entry`: единая мультиплагиновая CLAP-фабрика
- [x] `tools/bundle-sync`: атомарное обновление из GitHub Releases
- [x] `tools/analyzer`: стенд замеров VST3-референсов
- [x] `.github/CODEOWNERS`, `.github/workflows/release-bundle.yml`
- [x] `scripts/fork-plugin.ps1`, `scripts/setup-github.ps1`, `scripts/setup-clap-dir.ps1`
- [x] `AGENTS.md` и `CLAUDE.md`
- [x] `specs/studio-bundle/*`, `STATE.md`

## Фаза 3 — плагины (первые)
- [x] `khs-stereo`: замеры референса, DSP, UI, тесты
- [x] `khs-bitcrush`: замеры референса, DSP, UI, тесты
- [x] `khs-distortion`: замеры референса, DSP, UI, тесты
- [x] Компактный UI-редизайн `Bitcrush.T` / `Distortion.T`: шапка с Bypass и настройками, метаданные
      (автор/версия/FORK) только в оверлее настроек, уплотнённые `@oled`-виджеты
- [x] Сборка `StudioBundle.clap`, `cargo test --workspace`, `clap-validator`
- [x] Стандарт Ghost Precision (`design/oled-concepts/01-ghost-precision.slint`): токены и компоненты `@oled`
      (`OledEncoder`, `OledSlider`, `OledToggle`, `OledSegmented`, `OledLed`, `OledMeter`, `OledEq`, `OledTopBar`,
      `OledSettingsOverlay`), перевод всех трёх плагинов, оверлей настроек со слайдером масштаба `UI SCALE`
      (75/100/125 % через `LxSlintEditor` + `UiZoom`), правки AGENTS/CLAUDE, скиллов и спецификаций
- [x] Сборка `StudioBundle.clap`, `cargo test --workspace`, `clap-validator`

## Ночная волна (13 плагинов + добор, ветка feat/bxtrxyxl/initial-bundle)
- [x] Stereo.T — переименование kHs Stereo (UI, метаданные, NOTES)
- [x] Limiter.T (kHs Limiter) — замеры, DSP (2 ms lookahead), UI, тесты, clap-validator
- [x] Compressor.T (kHs Compressor) — замеры (static/modes/dynamics/bursts), DSP (RMS/Peak/Fast), UI, тесты, clap-validator
- [x] Shaper.T (kHs Shaper) — замеры (static/linear/nonlinear/filter/behavior), DSP (4× oversampled Hold/Mirror/Repeat wavefolder, FIR-компенсация, latency 101), UI, тесты, clap-validator
- [x] Phaser.T (kHs Phaser) — замеры (static/lfo/behavior), DSP (1–7 каскадных RBJ allpass, треугольный LFO в лог-частоте 0.027608·depth, spread 1.8°·spread, mix (1−m/2)x+(m/2)AP), UI, тесты, clap-validator
- [x] Chorus.T (kHs Chorus) — замеры (params/static/lfo/behavior), DSP (2/3-тапный модулируемый delay, Catmull-Rom 4 тапа, `d = base + 1 + A(1+sin θ)`, LFO `2π·rate·n/SR` в f64, taps 3: голоса 0/0.5/1.0·delay с ±120°, dry `1−m`, g `0.6m`, spread только гейны; taps 2: dry `1−m/2`, g `0.5m`, ψ_R = π·s), UI, тесты, clap-validator
- [x] Flanger.T (kHs Flanger) — замеры (params/static/lfo/behavior), DSP (33-тапное дробное ядро над Hann-sinc таблицей, LFO `d = D + A(1+sin(phase − 16w + ψ))`, ψ = ±(π/2)·s, равномощностный mix, кольцевой feedback `g = fb/100`; scroll: пара Гильберта Olli Niemitalo, поворот `α = (offset ∓ 90°·s)/2`, wet `β = −α − 8.657°`, motion ±0.5·motion Гц; latency 32), UI (620×428, SCROLL Off/On + 8 энкодеров), тесты, clap-validator
- [x] Ensemble.T (kHs Ensemble) — замеры (params/static/lfo/behavior), DSP (2..16 голосов, модулируемая задержка ±15 мс: Sine/Symmetric/Random, rate квадратично по detune, pan `g = √2·cos/sin(π/4(1−s·p_v))`, wet `(1/√V)Σ`, 16-tap Blackman-Harris sinc R=8, latency 730), UI (620×286, SCALE 75/100/125 %), 9 тестов, clap-validator
- [x] TapeStop.T (kHs Tape Stop) — замеры (params/static/behavior), DSP (транспорт x∈[0,1], v=1−x^curve, лаг += x^curve, 16-tap sinc·hann R=8, HPF fc=7.3+63.5·x^curve, startup 230, crossfade 238, fade 254 `(1−u)^2.65`, реверс середины рампы, latency 7), UI (620×286, Pause/Play + START/STOP/CURVE, SCALE 75/100/125 %), 11 тестов, clap-validator
- [x] Air.T (Fresh Air) — замеры (params/static/behavior: rank-1 ядро `k = G0·δ + a·E1`, 17-точечные таблицы G0/a, динамика mid peak / high RMS с T2(knob), stereo MAX-линковка, LS-ядра 8..192 кГц), DSP (2×64-tap FIR + детекторы, AURA exp(20), silence fast-path), UI (620×286, MID AIR/HIGH AIR/TRIM, SCALE 75/100/125 %), 15 тестов, clap-validator (451 tests run, 351 passed, 0 failed)
- [x] MicroShift.T (по документации, референс Soundtoys MicroShift не установлен — см. NOTES.md): DSP (LR2 SVF кроссовер Focus 20 Гц..10 кГц, питч-движок dual-tap Catmull-Rom с Hann/sin^6 кроссфейдом, стили I/II/III, 4× oversampled tanh-сатурация, компенсация задержки LATENCY_OS 10, silence fast-path), UI (620×286, STYLE I/II/III segmented + DETUNE/DELAY/MIX/FOCUS, SCALE 75/100/125 %), 18 property-тестов (референсных JSON нет), clap-validator
- [ ] Reverser.T (kHs Reverser)
- [ ] PitchShift.T (kHs Pitch Shifter)
- [ ] Convolver.T (kHs Convolver)
- [ ] Добор: Transient.T, Cramit.T, Cassette.T, ProL.T, GrossBeat.T

## Следующие волны
- [ ] kHs Shaper, Phaser, Chorus, Flanger, Ensemble, Limiter, Compressor
- [ ] kHs Pitch Shifter, Tape Stop, Reverser, Convolver
- [ ] Fresh Air, MicroShift
- [ ] Ozone 12 (модули, кроме Maximizer), RX 11 (De-ess, Spectral De-noise, Voice De-noise)
- [ ] Cramit PE, Pro-C 2, Pro-L 2, Pro-Q 4, soothe2
- [ ] Valhalla Room / VintageVerb / Shimmer / Delay, Blackhole, EchoBoy, Crystallizer, Decapitator
- [ ] RC-20, Cassette, VTM, Saturn 2, ShaperBox 3, Thermal, Portal, autochroma, Chroma
- [ ] Auto-Tune Pro, Gross Beat, Pitch Shifter (FL), Transient Processor (FL)
- [ ] Кастомизация темы (акцент/фон/контраст), frame-sync 60/120 Гц
- [ ] Синтезаторы (позже)
