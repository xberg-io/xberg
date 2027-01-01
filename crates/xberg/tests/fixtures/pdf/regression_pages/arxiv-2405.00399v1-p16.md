| And considering (3.22), we have the following estimate |  |  |  | ( | ) |  |
| --- | --- | --- | --- | --- | --- | --- |
|  | +1) | ¯ | η a 2 (W<sub>H</sub> ) |  | 1 |  |
| u<sub>i,h</sub> ¯ − E (ℓ i,h | u<sub>i,h</sub> ¯ | ≤ λ i,h 1 + | ( | )<sub>2</sub> 1 + | η 2 a (W<sub>H</sub> ) u<sub>i,h</sub> ¯ − E i,h (ℓ) u<sub>i,h</sub> ¯ | . (3.23) |
|  | a,h |  | λ δ (ℓ +1) 1 λ | λ δ (ℓ) 1 λ |  | a,h |

$u_{i,h}-E_{i,h}^{(\ell+1)}u_{i,h}$

The following $\parallel\cdot\parallel_{b}$-error estimate holds ( ) $u_{i,h}-E_{i,h}^{(\ell+1)}u_{i,h}$¯ ¯ ${}&#95;{b}\leq1+\frac{1}{\lambda_{1}\delta_{\lambda}^{(\ell+1)}}\eta_{a}(W_{H})u_{i,h}-E_{i,h}^{(\ell+1)}u_{i,h}$¯ ¯

$$
{}_{a,h}.
$$

(3.24)

From (3.23) and (3.24), the proof is completed.

**Corollary 3.1.** Under the conditions of Theorem 3.2, the eigenfunction approximation $u_{i,h}^{(\ell+1)}$ has the following error estimates $u_{i,h}-E_{i,h}^{(\ell+1)}u_{i,h}$¯ ¯ `{}_{a,h}\leq{}^{(}`$\gamma(\lambda_{i,h})^{)&#95;{\ell}}$¯ $u_{i,h}-E_{i,h}^{(1)}u_{i,h}$¯ ¯

$$
{}_{a,h},
$$

(3.25)

( ) $u_{i,h}-E_{i,h}^{(\ell+1)}u_{i,h}$¯ ¯

$$
{}_{b}\leq
$$

$1+\frac{1}{\lambda_{1}\delta_{\lambda}^{(\ell+1)}}\eta_{a}(W_{H})u_{i,h}-E_{i,h}^{(\ell+1)}u_{i,h}$¯ ¯

$$
{}_{a,h},
$$

(3.26)

where ( ) η<sub>a</sub> <sup>2</sup>(W<sub>H</sub>) 1

2

γ(λ¯<sub>i,h</sub>) = λ¯<sub>i,h</sub> 1 + ( )<sub>2</sub> 1 + η<sub>a</sub>(W<sub>H</sub>). (3.27)

(ℓ+1) (ℓ)

λ<sub>1</sub> δ λ<sub>1</sub>δ <sub>λ λ</sub> The error estimate for the eigenvalue approximation $\lambda_{i,h}^{(\ell)}$ can be deduced from Theorem 3.2 and

Remark 3.2.

# 4 Numerical experiments

In this section, numerical experiments are presented to validate our theoretical results. Here, we are concerned with the Laplace eigenvalue problem (2.1), where the computing domain is set to be the unit square Ω = (0$,1)\times(0,1).W_{H}$ and $V_{h}$ are chosen as the conforming linear element and the CR element spaces defined on the coarse mesh $\mathcal{T}&#95;{H}$ and the fine mesh $\mathcal{T}&#95;{h}$, respectively. The fine mesh $\mathcal{T}&#95;{h}$ is obtained from the coarse mesh $\mathcal{T}&#95;{H}$ by the regular refinement of uniform triangular mesh.

Since the coarse space $W_{H}$ is the conforming linear finite element space defined on the coarse mesh $\mathcal{T}&#95;{H}$, together with the theories of the error estimates of CR element and conforming linear element [8, 11], it is known that the following estimate holds when the mesh size h \< H, { } η<sub>a</sub>(W<sub>H</sub>) ≤ sup ∥T f − T<sub>h</sub>f∥<sub>a,h</sub> + inf ∥T f − v<sub>H</sub>∥<sub>a</sub>

v<sub>H</sub>

$$
\in W_{H}
$$

f∈L<sup>2</sup>(Ω)$,\parallel f\parallel_{b}$=1

$$
\leq CH,
$$

where the constant C depends on shape of the meshes $\mathcal{T}&#95;{H}$ and $\mathcal{T}&#95;{h}.$ Based on Theorems 3.1 and 3.2, the convergence results can be concluded with the following inequalities $u_{i,h}-F_{k,h}^{(\ell+1)}u_{i,h}$¯ ¯ ${}&#95;{a,h}\leq C^{(}CH^{)&#95;{2\ell}}$ $u_{i,h}-F_{k,h}^{(1)}u_{i,h}$¯ ¯

$$
{}_{a,h},
$$

$$
i=1,\cdot\cdot\cdot,k,
$$

(4.1)

16
