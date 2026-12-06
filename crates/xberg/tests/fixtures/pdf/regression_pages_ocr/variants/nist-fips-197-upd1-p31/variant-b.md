|  |  |  | ZO InvShiftRows | () |  |  |  |
| --- | --- | --- | --- | --- | --- | --- | --- |
| $7.0 | Sri | $r2 | §r,3 | 5,0 | 8,1 | $72 | $73 |

$0,0 | 0,1 | 30,2 | $0,3 $0,0 | $0,1 | $0,2 | $0,3

$10 | $11 | $1,2 | $1,3 PLLLO, $13 | $10 | $1,1 | 81,2 $2,0 | $2,1 | $2,2 | $2,3 PLLO, $2.2 | $2.3 | $2,0 | $21 $3.0 | $3,1 | $3,2 | $3,3 PLU, 83,1 | $3,2 | $3,3 | $3,0

Figure 9. Illustration of INVSHIFTROWS()

| Table 6. | INvSBox(): |  |  | substitution |  |  | values for |  | the byte xy y |  |  | (in hexadecimal format) |  |  |  |  |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 5.3.2 INVSUBBYTES() |  |  |  |  |  |  |  |  |  |  |  |  |  |  |  |  |
| INVSUBBYTES() |  | is the inverse |  |  | of | SUBBYTES(), |  |  | in which the inverse |  |  |  | of | SBox(), denoted by |  |  |
| INVSBox(), is applied to each byte of the state. |  |  |  |  |  |  |  | INvSBox() is |  |  | derived from Table 4 by switching |  |  |  |  |  |
| the roles of inputs and |  |  | outputs, as presented in Table 6: |  |  |  |  |  |  |  |  |  |  |  |  |  |
|  | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | a | b | c | d | e | f |
| OC OANAORBWNRF | 52 | 09 | 6a | d5 | 30 | 36 | a5 | 38 | bf | 40 | a3 | 9e | 81 | f3 | d7 | fb |
|  | 7c | e3 | 39 | 82 | 9b | 2f | ff | 87 | 34 | 8Be | 43 | 44 | c4 | de | e9 | ch |
|  | 54 | 7b | 94 | 32 | a6 | c2 | 23 | 3d | ee | 4c | 95 | Ob | 42 | fa | c3 | 4e |
|  | 08 | 2e | al | 66 | 28 | d9 | 24 | b2 | 76 | 5b | a2 | 49 | 6d | 8b | di | 25 |
|  | 72 | £8 | £6 | 64 | 86 | 68 | 98 | 16 | d4 | a4 | 5c | ce | 5d | 65 | b6 | 92 |
|  | 6c | 70 | 48 | 50 | fd | ed | b9 | da | Se | 15 | 46 | 57 | a7 | 8d | 9d | 84 |
|  | 90 | d8 | ab | 00 | 8c | be | d3 | Oa | f7 | e4 | 58 | 05 | b8 | b3 | 45 | 06 |
|  | dO | 2c | ite | 8f | ca | 3f | Of | O2 | ci | af | bd | 03 | O01 | 13 | 8a | 6b |
|  | 3a | 91 | 11 | 41 | 4f | 67 | de | ea | 97 | £2 | cf | ce | fO | b4 | e6 | 73 |
|  | 96 | ac | 74 | 22 | e7 | ad | 35 | 85 | e2 | £9 | 37 | e8 | 1c | 75 | df | Ge |
| TM | 47 | f1 | la | 71 | 1d | 29 | c5 | 89 | 6f | b7 | 62 | Oe | aa | 18 | be | 1b |
|  | 1f | dd | a8 | 33 | 88 | O7 | c7 | 31 | bi | 12 | 10 | 59 | 27 | 80 | ec | 5Bf |
|  | 60 | 51 | 7f | a9 | 19 | bS5 | 4a | Od | 2d | e5 | 7a | 9F | 93 | c9 | Yc | ef |
| *ORDOAN | aQ | eO0 | 3b | 4d | ae | 2a | £5 | bO | c8 | eb | bb | 3c | 83 | 53 | 99 | 61 |
|  | 17 | 2b | 04 | 7e | ba | 77 | d6 | 26 | e1 | 69 | 14 | 63 | 55 | 21 | Oc | 7d |

|  | 0 | 1 | 2 | 3 | 4 | 5 | 6 | y 7 | 8 | 9 a | b | c | d | e | f |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| OC | 52 | 09 | 6a | d5 | 30 | 36 | a5 | 38 | bf | 40 a3 | 9e | 81 | f3 | d7 | fb |
| OANAORBWNRF | 7c | e3 | 39 | 82 | 9b | 2f | ff | 87 | 34 | 8Be 43 | 44 | c4 | de | e9 | ch |
|  | 54 | 7b | 94 | 32 | a6 | c2 | 23 | 3d | ee | 4c 95 | Ob | 42 | fa | c3 | 4e |
|  | 08 | 2e | al | 66 | 28 | d9 | 24 | b2 | 76 | 5b a2 | 49 | 6d | 8b | di | 25 |
|  | 72 | £8 | £6 | 64 | 86 | 68 | 98 | 16 | d4 | a4 5c | ce | 5d | 65 | b6 | 92 |
|  | 6c | 70 | 48 | 50 | fd | ed | b9 | da | Se | 46 15 | 57 | a7 | 8d | 9d | 84 |
|  | 90 | d8 | ab | 00 | 8c | be | d3 | Oa | f7 | e4 58 | 05 | b8 | b3 | 45 | 06 |
|  | dO | 2c | ite | 8f | ca | 3f | Of | O2 | ci | af bd | 03 | O01 | 13 | 8a | 6b |
|  | 3a | 91 | 11 | 41 | 4f | 67 | de | ea | 97 | £2 cf | ce | fO | b4 | e6 | 73 |
|  | 96 | ac | 74 | 22 | e7 | ad | 35 | 85 | e2 | £9 37 | e8 | 1c | 75 | df | Ge |
|  | 47 | f1 | la | 71 | 1d | 29 | c5 | 89 | 6f | b7 62 | Oe | aa | 18 | be | 1b |
| TM |  |  |  |  |  |  |  |  |  |  |  |  |  |  |  |
|  | 1f | dd | a8 | 33 | 88 | O7 | c7 | 31 | bi | 12 10 | 59 | 27 | 80 | ec | 5Bf |
| *ORDOAN | 60 | 51 | 7f | a9 | 19 | bS5 | 4a | Od | 2d | e5 7a | 9F | 93 | c9 | Yc | ef |
|  | aQ 17 | eO0 2b | 3b 04 | 4d 7e | ae ba | 2a 77 | £5 d6 | bO 26 | c8 e1 | eb bb 69 14 | 3c 63 | 83 55 | 53 21 | 99 Oc | 61 7d |
