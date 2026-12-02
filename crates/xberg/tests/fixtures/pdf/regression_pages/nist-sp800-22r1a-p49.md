**2.11.3 Test Statistic and Reference Distribution**

*2*

∇ψ<sup>*2*</sup>

*m(obs)* and∇ ψ<sup>*2*</sup> *m(obs)*: A measure of how well the observed frequencies of *m*-bit patterns match the expected frequencies of the *m*-bit patterns.

The reference distribution for the test statistic is the χ<sup>*2*</sup> distribution.

**2.11.4 Test Description**

- (1) Form an augmented sequence ε′: Extend the sequence by appending the first *m-1* bits to the end of the sequence for distinct values of *n*.

For example, given $n = 10$ and $ε = 0011011101$. If $m = 3$, then ε *´* = *001101110100*. If $m = 2$, then ε *´* = *00110111010*. If $m = 1$, then ε *´* = the original sequence *0011011101*.

- (2) Determine the frequency of all possible overlapping *m*-bit blocks, all possible overlapping (*m-1)-bit* blocks and all possible overlapping *(m-2)*-bit blocks. Let *v*<sub>*i1*</sub>
  
  denote the frequency of the *m*-

*...i*<sub>*m*</sub>

bit pattern *i*<sub>*1*</sub>*…i*<sub>*m*</sub>*;* let *v*<sub>*i1*</sub> denote the frequency of the (*m-1)*-bit pattern *i*<sub>*1*</sub>*…i*<sub>*m-1*</sub>*;* and let

*...i*<sub>*m*</sub> <sub>−</sub> <sub>*1*</sub>

*v*<sub>*i1*</sub> denote the frequency of the (*m-2)*-bit pattern *i*<sub>*1*</sub>*…i*<sub>*m-2*</sub>*.*

*...i*<sub>*m*</sub> <sub>−</sub> <sub>*2*</sub>

For the example in this section, when $m = 3$, then $(m-1) = 2$, and $(m-2) = 1$. The frequency of all 3-bit blocks is: *v*<sub>*000*</sub> *= 0, v*<sub>*001*</sub> *= 1, v*<sub>*010*</sub> *= 1, v*<sub>*011*</sub> *= 2, v*<sub>*100*</sub> *= 1, v*<sub>*101*</sub> *= 2*<sub>*, 110*</sub> *v = 2, v*<sub>*111*</sub> *= 0.* The frequency of all possible (*m-1*)-bit blocks is: *v*<sub>*00*</sub> *= 1, v*<sub>*01*</sub> *= 3, v*<sub>*10*</sub> *= 3*<sub>*, 11*</sub> *v = 3.* The frequency of all (*m-2*)-bit blocks is: *v*<sub>*0*</sub> *= 4, v*<sub>*1*</sub> *= 6.*

*m 2* 

- (3) Compute: ψ<sup>*2*</sup> <sub>*m*</sub> = ∑

 *v*<sub>*i1*</sub>*...i*<sub>*m*</sub> *n i*<sub>*1*</sub> *...i*<sub>*m*</sub> *2 n*  *2*<sup>*m*</sup> *2* −  = ∑ − *n v*<sub>*i1*</sub>*...i*<sub>*m*</sub> *m 2*  *n i*<sub>*1*</sub> *...i*<sub>*m*</sub> *m* − *1 2*

ψ<sup>*2*</sup> <sub>*m*</sub> <sub>−</sub> <sub>*1*</sub> = ∑

*n i*<sub>*1*</sub> *...i*<sub>*m*</sub> <sub>−</sub><sub>*1*</sub>  *n*   *v*<sub>*i1*</sub> − *...i*<sub>*m*</sub> <sub>−</sub><sub>*1*</sub> *m* − *1*  *2 2 m* − *1 2*

 = ∑ − *n v*<sup>*2*</sup> <sub>*i1*</sub>*...i*<sub>*m*</sub> <sub>−</sub><sub>*1*</sub>

 *n i*<sub>*1*</sub> *...i*<sub>*m*</sub> <sub>−</sub><sub>*1*</sub> *m* − *2 2* ψ<sup>*2*</sup> <sub>*m*</sub> <sub>−</sub> <sub>*2*</sub> = ∑

*n i*<sub>*1*</sub>*...i*<sub>*m*</sub> <sub>−</sub> <sub>*2*</sub>  *n*   *v*<sub>*i1*</sub> − *...i*<sub>*m*</sub> <sub>−</sub> <sub>*2*</sub> *m* − *2*  *2 2 m* − *2 2*

 = ∑ − *n v*<sup>*2*</sup> <sub>*i1*</sub>*...i*<sub>*m*</sub> <sub>−</sub> <sub>*2*</sub>

 *n i*<sub>*1*</sub>*...i*<sub>*m*</sub> <sub>−</sub> <sub>*2*</sub> For the example in this section,

*3 2*

ψ<sup>*2*</sup>

$$
3 = 10 (0 + 1 + 1 + 4 + 1 + 4 + 4 + 1) − 10 = 12.8 − 10 = 2.8
$$

- (4) Compute: ∇ψ<sup>*2*</sup> <sub>*m*</sub> =ψ −ψ

2

2

ψ<sup>*2*</sup>

$$
2 = 10 (1+ 9 + 9 + 9) −10 = 11.2 −10 = 1.2 2
$$

ψ<sup>*2*</sup>

$$
1 = (16 + 36) −10 = 10.4 −10 = 0.4 10 2 2
$$

, and

*m m* − *1 2 2 2 2 2* ∇ = − *2* +

ψ ψ ψ<sub>*m*</sub> ψ *m m* − *1* For the example in this section, ∇ψ<sup>2</sup> <sub>*m*</sub> =ψ<sup>2</sup> <sub>*m*</sub> −ψ<sup>2</sup> <sub>*m*</sub> <sub>−1</sub>

.

*m* − *2*

= Ψ<sub>3</sub> <sup>2</sup> − Ψ<sub>2</sub> <sup>2</sup> = 2.8 −1.2 =1.6
