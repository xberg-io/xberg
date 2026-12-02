**References for Test**

- [1] I. J. Good (1953), "The serial test for sampling numbers and other tests for randomness," Proc. Cambridge Philos. Soc.. 47, pp. 276-284.
- [2] M. Kimberley (1987), "Comparison of two statistical tests for keystream sequences," Electronics Letters. 23, pp. 365-366.
- [3] D. E. Knuth (1998), The Art of Computer Programming. Vol. 2, 3rd ed. Reading: Addison- Wesley, Inc., pp. 61-80.
- [4] A. J. Menezes, P. C. van Oorschot, and S. A. Vanstone (1997), Handbook of Applied Cryptography. Boca Raton, FL: CRC Press, p. 181.

*Y*<sub>*i*</sub>( <sup>*m*</sup>) <sup>=</sup>( ε<sub>*i*</sub>

## 3.12 Approximate Entropy Test

,…,ε<sub>*i*</sub> <sub>+</sub> <sub>*m*</sub> <sub>−1</sub>

# )<sup>, set</sup>

1

*C*<sub>*i*</sub> <sup>*m*</sup> = *n* +1− *m* and

Approximate entropy characteristics [1] are based on repeating patterns in the string. If \#{<sup>*j*</sup> :1≤ $j < n$ − *m*,*Y*<sub>*j*</sub>

( <sup>*m*</sup> ) <sup>=</sup> *Y*<sub>*i*</sub>( <sup>*m*</sup>) }<sup>=</sup> π<sub>*l*</sub>

*n* +1− *m*

1 Φ<sup>(</sup> <sup>*m*</sup> <sup>)</sup> =

∑<sup>logC</sup><sub>*i*</sub> <sup>*m*</sup>

, *n* + 1− *m*

*i* +1

*C*<sub>*i*</sub> <sup>*m*</sup> is the relative frequency of occurrences of the pattern *Y*<sub>*i*</sub>(*m*) in the string, and -Φ<sup>(</sup><sup>*m*</sup><sup>)</sup>

the empirical distribution arising on the set of all 2<sup>*m*</sup> possible patterns of length *m*,

2<sup>*m*</sup>

is the entropy of

Φ<sup>(</sup> <sup>*m*</sup> <sup>)</sup> = ∑<sup>π</sup><sub>*l*</sub>logπ<sub>*l*</sub> ,

$$
l =1
$$

where π<sub>*l*</sub> is the relative frequency of pattern $l = (i_{1}$, …,*i*<sub>*m*</sub>) in the string.

The approximate entropy *ApEn* of order $m, m ≥ 1$ is defined as

*ApEn*( <sup>*m*</sup>) <sup>=</sup> Φ<sup>(</sup> <sup>*m*</sup> <sup>)</sup> − Φ<sup>(</sup> <sup>*m*</sup> <sup>+1)</sup> with *ApEn*(0) = -Φ<sup>(1)</sup>. "*ApEn*(*m*) measures the logarithmic frequency with which blocks of length *m* that are close together remain close together for blocks augmented by one position. Thus, small values of *ApEn*(*m*) imply strong regularity, or persistence, in a sequence. Alternatively, large values of *ApEn*(*m*) imply substantial fluctuation, or irregularity." [1, p. 2083].

Pincus and Kalman [2] defined sequence to be *m*-irregular (*m*-random) if its approximate entropy *ApEn*(*m*) takes the largest possible value. They evaluated quantities *ApEn*(*m*), *m* = 0, 1, 2 for binary and decimal expansions of *e*, π, 2 and 3 with the surprising conclusion that the expansion of 3 demonstrated more irregularity than that of π.
