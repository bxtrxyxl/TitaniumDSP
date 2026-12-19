# khs-bitcrush — reverse-engineering notes

Reference: installed `kHs Bitcrush.vst3` (kiloHearts Essentials), measured black-box through
`tools/analyzer` (pedalboard, 48 kHz, 1 kHz sine probes). Docs checked:
https://kilohearts.com/docs/snapins (kHs Bitcrush page, accessed 2026-12-19).

## Parameters

| UI | Range | Default | Model |
| --- | --- | --- | --- |
| Rate | 172…44100 Hz (log) | 6000 Hz | sample & hold phase accumulator `rate / sr` |
| Bits | 1…16 | 16 | mid-tread quantizer, `steps = 2^(bits−1)` |
| ADC Quality | 0…100 % | 100 % | 12th-order Butterworth LP at `rate/2` before S&H, blended by q |
| DAC Quality | 0…100 % | 0 % | same LP after S&H, blended by q (0 % = raw ZOH) |
| Dither | 0…100 % | 0 % | TPDF noise, ±1 LSB at full amount, before rounding |
| Quantize | 0…100 % | 100 % | blend between unquantized held sample and quantized value |
| Mix | 0…100 % | 100 % | dry/wet |

## Measurements vs model (1 kHz sine, 48 kHz)

| Params | Reference observation | Model |
| --- | --- | --- |
| default (6 kHz, 16 bit) | images at 5/7/11/13 kHz; 5 kHz ≈ −14 dB vs fundamental | ZOH images at `n·6k ± 1k`; 5 kHz ratio −14.0 dB (unit test ±3 dB) |
| rate 44.1 kHz, 16 bit | RMS 0.353 vs input 0.354 | within 2 % |
| rate 2 kHz, 1 kHz in, ADC 100 % | RMS 0.0006 (LP at rate/2 → −180° at 1 kHz, samples on zero crossings) | < 0.02 RMS (unit test) |
| rate 2 kHz, 1 kHz in, ADC 0 % | RMS 0.492 (raw S&H) | ~0.49 |
| rate 6 kHz, 1 kHz in, ADC 0/50/100 | identical (1 kHz far below rate/2) | identical |
| rate 6 kHz, DAC 100 % | 5 kHz image 0.0004 vs 0.0955 at DAC 0 (−47 dB) | 12th-order LP at 3 kHz → −53 dB |
| rate 2 kHz, 1 kHz in | fundamental −62.6 dB | near zero |
| bits 8/4 at 44.1 kHz | RMS unchanged, quantization noise rises | matches (noise rises with lower bits) |
| quantize 0 % | RMS unchanged vs input | quantizer disabled |

Tolerances: RMS ±2 % for transparent settings, 5 kHz image ratio ±3 dB, near-silence RMS < 0.02.
Exact noise floor of the reference's ADC/DAC filters is not replicated bit-for-bit.
