# bot-ml1 benchmark

- Opponent: `simple`; games: 100; target: 75; seed: 349; model loaded: true

| Series | Focus | Sole wins | Ties | Win rate | Avg score | Opponent avg |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| primary | ml1 | 46 | 1 | 0.460 | 65.830 | 51.440 |
| calibration | mid | 33 | 1 | 0.330 | 60.220 | 52.380 |

gate1: FAIL (sole wins 46/100, rate 0.460 >= 0.500 over >= 100 games; avg score 65.830 vs 51.440)
Gate failure overridden with `--allow-fail`.
