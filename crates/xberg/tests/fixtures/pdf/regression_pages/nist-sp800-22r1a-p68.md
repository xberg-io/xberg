∞

⎡ 1 ⎤ *p*<sub>*M*</sub> ≈∏<sup>1</sup>− = 0.2888..., ⎢

⎥ ⎣ 2<sup>*j*</sup> ⎦ $j =1$

*p*<sub>*M*</sub> <sub>−1</sub> ≈ 2 *p*<sub>*M*</sub> ≈ 0.5776..., 4 *p*<sub>*M*</sub> *p*<sub>*M*</sub> <sub>−2</sub> ≈ ≈ 0.1284... 9 and all other probabilities are very small (≤ 0.005) when $M ≥ 10$.

For the *N* square matrices obtained, their ranks *R*<sub>*l*</sub>, *l* = 1,…, *N* are evaluated, and the frequencies *F*<sub>*M*</sub>, *F*<sub>*M*</sub> <sub>−1</sub>, and *N* − *F*<sub>*M*</sub> − *F*<sub>*M*</sub> <sub>−1</sub> of the values *M*, *M*-1 and of ranks not exceeding *M*-2 are determined:

*F*<sub>*M*</sub> =\#{ *R*<sub>*l*</sub> = *M* }<sup>,</sup> *F*<sub>*M*</sub> <sub>−1</sub> =\#{ *R*<sub>*l*</sub> = *M* −1}<sup>.</sup>

To apply the Χ<sup>2</sup>-test, use the classical statistic *F*<sub>*M*</sub>

| ( F<sub>M</sub> − 0.2888 N ) 2 ( F − − 0.5776 N ) 2 ( N − F<sub>M</sub> − F<sub>M</sub> M |  |  | − 0.1336 N ) 2 |  |
| --- | --- | --- | --- | --- |
| Χ 2 = | + 1 | + | − 1 | , |
| 0.2888 N | 0.5776 N |  | 0.13336 N |  |

which, under the null (randomness) hypothesis, has an approximate Χ<sup>2</sup>-distribution with 2 degrees of

freedom. The reported *P-value* is exp{−Χ<sup>2</sup>(*obs*)/2}.

Interpretation of this test: large values of Χ<sup>2</sup>(*obs*) indicate that the deviation of the rank distribution from that corresponding to a random sequence is significant. For example, pseudo random matrices produced by a shift-register generator formed by less than *M* successive vectors systematically have rank *R*<sub>*l*</sub> ≡ *M* , while for truly random data, the proportion of such occurrences should be only about 0.29.

**References for Test**

- [1] George Marsaglia, DIEHARD: a battery of tests of randomness. http://www.stat.fsu.edu/pub/diehard/.
- [2] I. N. Kovalenko (1972), "Distribution of the linear rank of a random matrix," Theory of Probability and its Applications. 17, pp. 342-346.
- [3] G. Marsaglia and L. H. Tsay (1985), "Matrices and the structure of random number sequences," Linear Algebra and its Applications. Vol. 67, pp. 147-156.

**3.6 Discrete Fourier Transform (Specral) Test**

The test described here is based on the discrete Fourier transform. It is a member of a class of procedures known as spectral methods. The Fourier test detects periodic features in the bit series that would indicate a deviation from the assumption of randomness.

Let *x*<sub>*k*</sub> be the *k*<sup>*th*</sup> bit, where $k = 1$, ..., *n*. Assume that the bits are coded -1 and +1. Let
