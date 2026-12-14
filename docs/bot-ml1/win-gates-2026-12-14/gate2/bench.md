# bot-ml1 benchmark

- Opponent: `mid`; games: 200; target: 75; seed: 349; model loaded: true

| Series | Focus | Sole wins | Ties | Win rate | Avg score | Opponent avg |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| primary | ml1 | 44 | 2 | 0.220 | 52.580 | 52.770 |
| calibration | mid | 59 | 1 | 0.295 | 57.905 | 50.953 |

gate2: FAIL (sole wins 44/200, rate 0.220 > 0.250 over >= 200 games; avg score 52.580 vs 52.770)
Gate failure overridden with `--allow-fail`.
