4 Lavanya V Salian, Samala Rathan, Debojyoti Ghosh

We have extended the expression (2.3) to achieve up to tenth-order accuracy, denoted as the third derivative cell-node compact scheme (TDCNCS). The general form is given by (2.4)

$$
\beta f_{j-2}'''+\alpha f_{j-1}'''+f_{j}'''+\alpha f_{j+1}'''+\beta f_{j+2}'''=a\frac{f_{j+2}-2f_{j+1}+2f_{j-1}-f_{j-2}}{2h^{3}}+b\frac{f_{j+3}-3f_{j+1}+3f_{j-1}-f_{j-3}}{8h^{3}}
$$

$$
f_{j+4}-4f_{j+1}+4f_{j-1}-f_{j-4}.
$$

$$+c$$

$$
20h^{3}
$$

The third derivative cell-centered compact scheme (TDCCCS) is given by (2.5) f

3 − 3f 1 + 3f 1 − f 3 f 5 − 5f 1 + 5f 1 − f 5 j+ j+ j− j− j+ j+ j− j− 2 2 2 2 2 2 2 2

βf<sup>′′′</sup> <sub>j−2</sub> + αf<sup>′′′</sup> <sub>j−1</sub> + f<sub>j</sub> <sup>′′′</sup> + αf<sup>′′′</sup> <sub>j+1</sub> + βf<sup>′′′</sup> <sub>j+2</sub> = a + b h<sup>3</sup> 5h<sup>3</sup> f 7 − 7f 1 + 7f 1 − f<sub>j</sub>

7 j+ j+ j− − 2 2 <sub>2 2</sub>

$$+c$$

.

$$
14h^{3}
$$

| Scheme | Table 1. The coefficients of TDCNCS schemes. a | b | c | α | β | Order |
| --- | --- | --- | --- | --- | --- | --- |
| TDCNCS-E2 | 1 | 0 | 0 | 0 | 0 | 2 |
| TDCNCS-E4 | 2 | -1 | 0 | 0 | 0 | 4 |
| TDCNCS-E6 | 169 | -12 | 7 | 0 | 0 | 6 |
|  | 60 | 5 | 12 |  |  |  |
| TDCNCS-T4 | 2 | 0 | 0 | 1 | 0 | 4 |
|  |  |  |  | 2 |  |  |
| TDCNCS-T6 | 2 | -1 | 0 | 7 | 0 | 6 |
|  |  | 8 |  | 16 |  |  |
| TDCNCS-T8 | 2367 | -167 | 1 | -205 | 0 | 8 |
|  | 1180 | 1180 | 236 | 472 |  |  |
| TDCNCS-P6 | 40 | 0 | 0 | 4 | 1 | 6 |
|  | 21 |  |  | 9 | 126 |  |
| TDCNCS-P8 | 160 | -5 | 0 | 147 | -1 | 8 |
|  | 83 | 166 |  | 332 | 166 |  |
| TDCNCS-P10 | 18221 | -1846 | 5 | 799 | -557 | 10 |
|  | 5478 | 913 | 66 | 2739 | 5478 |  |

Table 2. The coefficients of TDCCCS schemes.

**Scheme a b c**

α β

**Order**

TDCCCS-E2 1 0 0 0 0 2

13

TDCCCS-E4

$$-\frac{5}{8}$$

0 0 0 4 8

1299 259

TDCCCS-E6

$$-\frac{499}{384}$$

0 0 6 640 960

4 1

TDCCCS-T4 0 0 0 4 3 6

205 35 37

TDCCCS-T6 0 0 6 166 166 166

1058279 96627 3229

TDCCCS-T8

$$-\frac{24787}{487600}$$

0 8 975200 195040 12190

320 134

TDCCCS-P6 0 0

$$-\frac{7}{1398}$$

6 233 699

49720 91400 28838 3541

TDCCCS-P8 0 8 79903 79903 79903 159806

55463611 677644345 6301771 93443398 15505921

TDCCCS-P10 10 150617762 451853286 225926643 225926643 451853286
