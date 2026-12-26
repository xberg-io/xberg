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

Table 1. The coefficients of TDCNCS schemes.

| Scheme | a | b | c | α | β | Order |
| --- | --- | --- | --- | --- | --- | --- |
| TDCNCS-E2 | 1 | 0 | 0 | 0 | 0 | 2 |
| TDCNCS-E4 | 2 | -1 | 0 | 0 | 0 | 4 |
| TDCNCS-E6 | 169/60 | −12/5 | 7/12 | 0 | 0 | 6 |
| TDCNCS-T4 | 2 | 0 | 0 | 1/2 | 0 | 4 |
| TDCNCS-T6 | 2 | −1/8 | 0 | 7/16 | 0 | 6 |
| TDCNCS-T8 | 2367/1180 | −167/1180 | 1/236 | −205/472 | 0 | 8 |
| TDCNCS-P6 | 40/21 | 0 | 0 | 4/9 | 1/126 | 6 |
| TDCNCS-P8 | 160/83 | −5/166 | 0 | 147/332 | -1/166 | 8 |
| TDCNCS-P10 | 18221/5478 | −1846/913 | 5/66 | 799/2739 | -557/5478 | 10 |

5478 66 2739

Table 2. The coefficients of TDCCCS schemes.

| Scheme | a | b | c | α | β | Order |
| --- | --- | --- | --- | --- | --- | --- |
| TDCCCS-E2 | 1 | 0 | 0 | 0 | 0 | 2 |
| TDCCCS-E4 | 13/8 | −5/8 | 0 | 0 | 0 | 4 |
| TDCCCS-E6 | 1299/640 | −499/384 | 259/960 | 0 | 0 | 6 |
| TDCCCS-T4 | 4/3 | 0 | 0 | 1/6 | 0 | 4 |
| TDCCCS-T6 | 205/166 | 35/166 | 0 | 37/166 | 0 | 6 |
| TDCCCS-T8 | 1058279/975200 | 96627/195040 | -24787/487600 | 3229/12190 | 0 | 8 |
| TDCCCS-P6 | 320/233 | 0 | 0 | 134/699 | -7/1398 | 6 |
| TDCCCS-P8 | 49720/79903 | 91400/79903 | 0 | 28838/79903 | 3541/159806 | 8 |
| TDCCCS-P10 | 55463611/150617762 | 677644345/451853286 | 6301771/225926643 | 93443398/225926643 | 15505921/451853286 | 10 |

150617762 451853286 225926643 225926643 451853286
