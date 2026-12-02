**3.8 Overlapping Template Matching Test**

This test rejects sequences which show too many or too few occurrences of *m*-runs of ones, but can be easily modified to detect irregular occurrences of any periodic pattern *B*.

To implement this test, parameters *M* and *N* are determined so that *n* = *MN*, i.e., the original string is partitioned into *N* blocks, each of length *M*.

Let *W*<sub>*j*</sub> ˜ = *W*<sub>*j*</sub> ˜ *m* in the jth block.

(*m*, *n*) <sup>be the number of (possibly overlapping) runs of ones of length</sup>

The asymptotic distribution of *W*<sub>*j*</sub> is the compound Poisson distribution (the so-called Pòlya-Aeppli law, see[1]):

⎧

⎪λ(*e*<sup>*t*</sup> −1)⎪⎫ *E* exp{*tW* ˜ <sub>*j*</sub> } → exp ⎨ (5) ⎬

⎪ 2 − *e*<sup>*t*</sup> ⎪ ⎩ ⎭

when $(M − m + 1)2^{− m} → λ > 0 (t$ is a real variable).

The corresponding probabilities can be expressed in terms of the confluent hypergeometric function $Φ = F_{1}$. If *U* denotes a random variable with the compound Poisson asymptotic distribution, then for u ≥ 1 1 with $η = λ/2$.

*u l*

*e*<sup>−η</sup> ⎛ *u* −1⎞η ηe<sup>−2η</sup> *P* ( *u*)=

∑<sub>⎜</sub>

⎟ = $Φ( U = u +1,2,η)$<sup>.</sup>

*u*

2<sup>*u*</sup> ⎝ *l* −1⎠ *l*\! 2

$$
l =1
$$

For example, *P* ( *U* = 0)= *e*<sup>−η</sup>, η *P* (*U* = 1)= *e*<sup>−η</sup>, 2 ηe<sup>−η</sup> *P* ( *U* = 2)= [η + 2]<sup>,</sup> 8 ⎡

2

ηe<sup>−η</sup> η ⎤ *P* ( *U* = 3)= ⎢ + η + 1⎥, 8 ⎣ 6 ⎦ ⎡

3

ηe<sup>−η</sup> η η<sup>2</sup> 3η ⎤ *P* (*U* = 4)= ⎢ + + + 1⎥. 16 ⎣24 2 2 ⎦ More accurate, but also more complicated, expressions are given in [3]. These expressions yield the following probabilities:

| π <sub>0</sub> | 0.364091 |
| --- | --- |
| π <sub>1</sub> | 0.185659 |
| π<sub>2</sub> | 0.139381 |
| π <sub>3</sub> | 0.100571 |
| π<sub>4</sub> | 0.0704323 |
| π <sub>5</sub> | 0.139865 |
