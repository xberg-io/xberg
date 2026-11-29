**3.8 Overlapping Template Matching Test**

This test rejects sequences which show too many or too few occurrences of *m*-runs of ones, but can be easily modified to detect irregular occurrences of any periodic pattern *B*.

To implement this test, parameters *M* and *N* are determined so that *n* = *MN*, i.e., the original string is partitioned into *N* blocks, each of length *M*.

Let *W*<sub>*j*</sub> ˜ = *W*<sub>*j*</sub> ˜ *m* in the jth block.

(<sup>*m*</sup>, *n*) <sup>be the number of (possibly overlapping) runs of ones of length</sup>

The asymptotic distribution of *W*<sub>*j*</sub> is the compound Poisson distribution (the so-called Pòlya-Aeppli law, see[1]):



λ(*e*<sup>*t*</sup> −1)<sup></sup> *E* exp{<sup>*tW*</sup> ˜ <sub>*j*</sub> } <sup>→</sup> exp  (5) 

 2 − *e*<sup>*t*</sup>   

when (<sup>*M*</sup> − *m* + 1)2<sup>−</sup> <sup>*m*</sup> → λ \> 0 (*t* is a real variable).

The corresponding probabilities can be expressed in terms of the confluent hypergeometric function $Φ = F_{1}$. If *U* denotes a random variable with the compound Poisson asymptotic distribution, then for u ≥ 1 1 with $η = λ/2$.

*u l*

*e*<sup>−η</sup>  *u* −1η ηe<sup>−2η</sup> *P* ( *u*)<sup>=</sup>

∑<sub></sub>

 = Φ( *U* = <sup>*u*</sup> +1,2,η)<sup>.</sup>

*u*

2<sup>*u*</sup>  *l* −1 *l*\! 2

$$
l =1
$$

For example, *P* ( <sup>*U*</sup> = 0)<sup>=</sup> *e*<sup>−η</sup>, η *P* (<sup>*U*</sup> = 1)<sup>=</sup> *e*<sup>−η</sup>, 2 ηe<sup>−η</sup> *P* ( <sup>*U*</sup> = 2)<sup>=</sup> [<sup>η</sup> + 2]<sup>,</sup> 8 

2

ηe<sup>−η</sup> η  *P* ( <sup>*U*</sup> = 3)<sup>=</sup>  + η + 1, 8  6  

3

ηe<sup>−η</sup> η η<sup>2</sup> 3η  *P* (<sup>*U*</sup> = 4)<sup>=</sup>  + + + 1. 16 24 2 2  More accurate, but also more complicated, expressions are given in [3]. These expressions yield the following probabilities:

| π <sub>0</sub> | 0.364091 |
| --- | --- |
| π <sub>1</sub> | 0.185659 |
| π<sub>2</sub> | 0.139381 |
| π <sub>3</sub> | 0.100571 |
| π<sub>4</sub> | 0.0704323 |
| π <sub>5</sub> | 0.139865 |
