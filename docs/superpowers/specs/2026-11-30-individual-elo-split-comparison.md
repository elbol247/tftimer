# Elo split comparison: old (fe11b3c) vs new (295f682)

Data: copy of the dev DB (user's stable data). Old on 8083, new on 8084, both after POST /elo/recalculate.

## Full table (sorted by new rank)

| Name | Matches | Old | New | Δ | Rank old → new |
|---|---|---|---|---|---|
| Tomas | 215 | 1550.71 | 1333.27 | -217.44 | 1 → 1 |
| Buko | 256 | 1411.53 | 1330.65 | -80.88 | 2 → 2 |
| Laco | 158 | 1325.15 | 1322.28 | -2.87 | 4 → 3 |
| Valer | 64 | 1247.29 | 1263.20 | +15.91 | 5 → 4 |
| Peter | 324 | 1383.06 | 1259.77 | -123.29 | 3 → 5 |
| Noro | 329 | 1227.19 | 1230.58 | +3.39 | 6 → 6 |
| Adam | 1 | 1192.54 | 1192.54 | +0.00 | 7 → 7 |
| Martin | 31 | 1143.14 | 1175.21 | +32.07 | 9 → 8 |
| Matej | 89 | 1083.47 | 1158.39 | +74.92 | 11 → 9 |
| Richard | 31 | 1160.73 | 1146.49 | -14.24 | 8 → 10 |
| Fero | 21 | 1079.98 | 1126.70 | +46.72 | 12 → 11 |
| Roman | 264 | 927.07 | 1121.02 | +193.95 | 14 → 12 |
| Michal | 43 | 967.80 | 1075.20 | +107.40 | 13 → 13 |
| Slavo | 110 | 1100.33 | 1064.70 | -35.63 | 10 → 14 |

## Top 5 risers

- Roman: +193.95 (927.07 → 1121.02)
- Michal: +107.40 (967.80 → 1075.20)
- Matej: +74.92 (1083.47 → 1158.39)
- Fero: +46.72 (1079.98 → 1126.70)
- Martin: +32.07 (1143.14 → 1175.21)

## Top 5 fallers

- Tomas: -217.44 (1550.71 → 1333.27)
- Peter: -123.29 (1383.06 → 1259.77)
- Buko: -80.88 (1411.53 → 1330.65)
- Slavo: -35.63 (1100.33 → 1064.70)
- Richard: -14.24 (1160.73 → 1146.49)

## Largest |Δ|

Tomas: -217.44

## Zero-sum check

- Σ(rating − 1200) old: -0.01
- Σ(rating − 1200) new: 0.00
- Difference: 0.01 (PASS, within rounding of 2-decimal ratings across 14 players)

## Stats equality (GET /stats: matches/wins/losses/draws)

- PASS: identical for all 14 players

## Unequal-size teams

- 0 of 484 matches have teams of unequal size.

## Two example matches with large teammate rating gaps

### Match 381 (session 159), team 1 pair, new-run pre-match gap 376.6; score 4-10, winner team 2

| Player | Team | Old before | Old Δ | New before | New Δ |
|---|---|---|---|---|---|
| Roman | 1 | 865.30 | -5.20 | 1029.66 | -3.23 |
| Tomas | 1 | 1523.34 | -5.20 | 1406.30 | -12.34 |
| Buko | 2 | 1432.75 | +5.20 | 1362.45 | +6.33 |
| Peter | 2 | 1342.04 | +5.21 | 1257.70 | +9.25 |

### Match 375 (session 157), team 1 pair, new-run pre-match gap 348.3; score 10-9, winner team 1

| Player | Team | Old before | Old Δ | New before | New Δ |
|---|---|---|---|---|---|
| Roman | 1 | 868.69 | +8.50 | 1029.52 | +9.39 |
| Buko | 1 | 1426.73 | +8.50 | 1377.78 | +3.76 |
| Peter | 2 | 1329.25 | -8.50 | 1229.58 | -6.44 |
| Laco | 2 | 1274.50 | -8.50 | 1245.01 | -6.71 |
