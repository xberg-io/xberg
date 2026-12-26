FIPS 197 ADVANCED ENCRYPTION STANDARD (AES)

|  |  |  | ZO \| InvShiftRows | () ] |  |  |  |
| --- | --- | --- | --- | --- | --- | --- | --- |
| $r,0 | Sr | 8r,2 | 8r,3 | 5,0 | 3,1 | 372 | $73 |

| $0,0 \| 0,1 \| 30,2 \| $0,3 |  |  | $0,0 \| 50,1 \| $0,2 \| $0,3 |
| --- | --- | --- | --- |
| $10 \| $11 \| $1,2 \| $1,3 |  | PLLLO, | $1,3 \| $1,0 \| $1,1 \| $1,2 |
| 82,0 \| $2,1 \| $2,2 \| $2.3 |  | PLLIO, | $2.2 \| $2.3 \| $2,0 \| $2,1 |
| $3,0 \| $3,1 \| $3,2 \| $3.3 |  | PLLLO, | $3,1 \| $3,2 \| $3,3 \| $3,0 |
|  | Figure 9. Illustration of INVSHIFTROWS() |  |  |

| Table 6. | INVSBOx(): |  |  | substitution values for |  |  |  |  | the byte xy (in hexadecimal format) y |  |  |  |  |  |  |  |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 5.3.2 InvSUBBYTES() |  |  |  |  |  |  |  |  |  |  |  |  |  |  |  |  |
| INVSUBBYTES() |  | is the inverse |  |  | of SUBBYTESQ, |  |  |  | in which the inverse of SBOXQ, denoted by |  |  |  |  |  |  |  |
| INVSBOXx(,, is applied to each byte of the state. |  |  |  |  |  |  |  | INVSBOX() is |  |  | derived from Table 4 by switching |  |  |  |  |  |
| the roles of inputs and |  |  | outputs, as presented in Table 6: |  |  |  |  |  |  |  |  |  |  |  |  |  |
|  | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | a | b | c | d | oe | f |
| OO DWIHDHEOPBWNHer | 52 | 09 | 6a | aS | 30 | 36 | a5 | 38 | bf | 40 | a3 | %e | 81 | £3 | dA? | fb |
|  | Je | e3 | 39 | 82 | 9b | 2f | FF | 87 | 34 | Be | 43 | 44 | c4 | de | e393 | ch |
|  | 54 | 7b | 94 | 32 | a6 | c2 | 23 | 3d | ee | 4c | 95 | Ob | 42 | fa | c¢c3 | de |
|  | 08 | 2e | al | 66 | 28 | d9 | 24 | b2 | 76 | Sb | a2 | 49 | 6d | 8b | dl | 25 |
|  | 72 | £8 | £6 | 64 | 86 | 68 | 98 | 16 | d4 | a4 | Se | cc | 5d | 65 | b6 | 92 |
|  | 6c | 70 | 48 | 50 | fd | ed | b9 | da | Se | 15 | 46 | 57 | a? | 8d | 9d | 84 |
|  | 90 | d8 | ab | 00 | 8c | be | d3 | Oa | £7 | e€4 | 58 | O05 | b8 | b3 | 45 | 06 |
|  | dQ | 2c | le | 8f | ca | 3f | Of | O2 | cl | af | bd | O03 | O01 | 13 | 8a | 6b |
|  | 3a | 91 | 11 | 41 | \#4f | 67 | de | ea | 97 | £2 | cf | ce | FO | b4 | e6 | 73 |
|  | 96 | ac | 74 | 22 | e7 | ad | 35 | 85 | e2 | f£9 | 37 | e8 | le | 75 | df | 6e |
|  | 47 | f1 | la | 71 | ld | 29 | c5 | 89 | 6f | b? | 62 | Oe | aa | 18 | be | 1b |
|  | fe | 56 | 3e | 4b | c6 | d2 | 79 | 20 | Ya | db | cO | fe | 78 | cd | 5a | £4 |
|  | 1f | dd | a8 | 33 | 88 | O7 | cc? | 31 | bl | 12 | 10 | 59 | 27 | 80 | ec | 5f |
| mhOoaaAaAFWMwW | 60 | 51 | 7f | a9 | 19 | bS | 4a | Od | 2d | e5 | Va | 9F | 93 | c9 | Ye | ef |
|  | aQ | e0 | 3b | 40d | ae | 2a | £5 | bO | c8 | eb | bb | 3c | 83 | 53 | 99 | 61 |
|  | 17 | 2b | 04 | Te | ba | 77 | d6&é | 26 | el | 69 | 14 | 63 | 55 | 21 | Oc | Fd |

|  | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | y 8 | 9 | a | b | c | d | f oe |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| OO | 52 | 09 | 6a | aS | 30 | 36 | a5 | 38 | bf | 40 | a3 | %e | 81 | £3 | dA? fb |
| DWIHDHEOPBWNHer | Je | e3 | 39 | 82 | 9b | 2f | FF | 87 | 34 | Be | 43 | 44 | c4 | de | e393 ch |
|  | 54 | 7b | 94 | 32 | a6 | c2 | 23 | 3d | ee | 4c | 95 | Ob | 42 | fa | c¢c3 de |
|  | 08 | 2e | al | 66 | 28 | d9 | 24 | b2 | 76 | Sb | a2 | 49 | 6d | 8b | 25 dl |
|  | 72 | £8 | £6 | 64 | 86 | 68 | 98 | 16 | d4 | a4 | Se | cc | 5d | 65 | b6 92 |
|  | 6c | 70 | 48 | 50 | fd | ed | b9 | da | Se | 15 | 46 | 57 | a? | 8d | 9d 84 |
|  | 90 | d8 | ab | 00 | 8c | be | d3 | Oa | £7 | e€4 | 58 | O05 | b8 | b3 | 06 45 |
|  | dQ | 2c | le | 8f | ca | 3f | Of | O2 | cl | af | bd | O03 | O01 | 13 | 6b 8a |
|  | 3a | 91 | 11 | 41 | \#4f | 67 | de | ea | 97 | £2 | cf | ce | FO | b4 | e6 73 |
|  | 96 | ac | 74 | 22 | e7 | ad | 35 | 85 | e2 | f£9 | 37 | e8 | le | 75 | df 6e |
|  | 47 | f1 | la | 71 | ld | 29 | c5 | 89 | 6f | b? | 62 | Oe | aa | 18 | be 1b |
|  | fe | 56 | 3e | 4b | c6 | d2 | 79 | 20 | Ya | db | cO | fe | 78 | cd | 5a £4 |
| mhOoaaAaAFWMwW | 1f | dd | a8 | 33 | 88 | O7 | cc? | 31 | bl | 12 | 10 | 59 | 27 | 80 | 5f ec |
|  | 60 | 51 | 7f | a9 | 19 | bS | 4a | Od | 2d | e5 | Va | 9F | 93 | c9 | Ye ef |
|  | aQ 17 | e0 2b | 3b 04 | 40d Te | ae ba | 2a 77 | £5 d6&é | bO 26 | c8 el | eb 69 | bb 14 | 3c 63 | 83 55 | 53 21 | 99 61 Oc Fd |

23
