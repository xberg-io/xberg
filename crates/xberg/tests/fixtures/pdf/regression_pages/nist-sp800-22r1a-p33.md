For example, if $n = 20, M = Q = 3$, and $ε = 01011001001010101101$, then partition the stream

 *n* 

into *N =*<sub></sub>  *= 2* matrices of cardinality *M* · *Q* (3·3 = 9). Note that the last two bits (0 and 1)

 *3* · *3* 

*0 1 0 0 1 0* will be discarded. The two matrices are *1 1 0* and *1 0 1* . Note that the first matrix *0 1 0 0 1 1* consists of the first three bits in row 1, the second set of three bits in row 2, and the third set of three bits in row 3. The second matrix is similarly constructed using the next nine bits in the sequence.

- (2) Determine the binary rank ( *R*<sub></sub>) of each matrix, where  = 1,..., *N* . The method for determining the rank is described in Appendix A.

For the example in this section, the rank of the first matrix is $2 (R_{1} = 2)$, and the rank of the second matrix is $3 (R_{2} = 3)$.

- (3) Let *F*<sub>*M*</sub> = the number of matrices with *R*<sub></sub>= *M* (full rank),

*F*<sub>*M-1*</sub> = the number of matrices with *R*<sub></sub>= *M-1* (full rank - 1), *N – F*<sub>*M*</sub> *- F*<sub>*M-1*</sub> = the number of matrices remaining.

For the example in this section, *F*<sub>*M*</sub> *= F*<sub>*3*</sub> *= 1* (*R*<sub>*2*</sub> has the full rank of 3 *), F*<sub>*M-1*</sub> *= F*<sub>*2*</sub> *= 1* (*R*<sub>*1*</sub> has rank 2), and no matrix has any lower rank.

- (4) Compute

2 2

( *F*<sub>*M*</sub> − 0.2888 *N* ) ( *F*<sub>*M*</sub> <sub>−1</sub> − 0.5776 *N* ) ( *N* − *F*<sub>*M*</sub> − *F*<sub>*M*</sub> <sub>−1</sub> − 0.1336 *N* )<sup>2</sup>

χ<sup>2</sup> (*obs* ) = + + .

0.2888 *N* 0.5776 *N* 0.1336 *N*

For the example in this section,

2 2 2

(<sub>1</sub>− 0.2888· 2) (<sub>1</sub>− 0.5776 · 2) (<sub>2</sub> −1−1− 0.1336 · 2)

χ<sup>2</sup>(*obs* ) = + + *= 0.596953.*

0.2888· 2 0.5776 · 2 0.1336 · 2

( *obs* ) / 2

- (5) Compute *P* − *value* = *e*<sup>−χ2</sup> . Since there are 3 classes in the example, the *P-value* for the

 χ<sup>2</sup>(*obs* )  example is equal to *igamc* 1,  .   2 

For the example in this section, *P-value = e*

**2.5.5 Decision Rule (at the 1% Level)**

that the sequence is random.

*0.596953 2*

= 0.741948.

If the computed *P-value* is \< 0.01, then conclude that the sequence is non-random. Otherwise, conclude
