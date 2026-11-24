# supervised vs RL benchmark comparison

- Target: 10; seed: 7; games: 100 (gate1) / 200 (gate2)

| Gate | Checkpoint | Pass | Sole wins | Win rate | Avg score |
| --- | --- | --- | ---: | ---: | ---: |
| gate1 | supervised | no | 32/100 | 0.320 | 8.200 |
| gate1 | rl | no | 30/100 | 0.300 | 7.440 |
| gate2 | supervised | no | 36/200 | 0.180 | 5.110 |
| gate2 | rl | no | 40/200 | 0.200 | 4.580 |

gate1 delta: win rate -0.020, avg score -0.760; gate2 delta: win rate 0.020, avg score -0.530
Promotion (advisory, never automatic): NO — gate 1 regressed or failed; keep the supervised artifact
