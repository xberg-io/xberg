and the proposed method achieves better interference suppression effect. Compared with image inpainting networks, this method holds stronger generalization ability in crosssensor experiments. Even if the training data and testing data come from different sensors, the algorithm can still achieve excellent results. What's more, our method only requires the interfered data to perform interference suppression. Therefore, this approach can bypass the issue of incomplete data. The organization of this paper is as follows: Section 2 introduces the signal model and the network. Section 3 presents the experimental results. And section 4 provides a summary of the entire paper.

- II. METHOD

This paper proposes a network based on domain invariant features (DIFNet), and embeds the RFI suppression into SAR imaging process. The overall process is illustrated in Fig. 1, and the algorithm is shown in Algorithm I. Algorithm I: DIFNet's pipeline

1. Detect RFI in SAR images;
2. If there are SAR echoes: Locate interference echoes; else: Convert interfered images into echoes;
3. Perform STFT pulse-by-pulse;
4. Predict RFI by DIFNet;
5. Subtract RFI;
6. Perform ISTFT pulse-by-pulse;
7. Convert SAR echoes into SAR images.

1, Detect/SAR Inverse Imaging 4, Substract 6. SAR Imaging

“SION

ieee C \\e

2\. STFT 3. DIFNet 5. ISTFT

**Fig. 1.** Flow chart of RFI suppression network based on domain invariant features.

- A. *RFI signal model*

Common RFI can be categorized into narrowband interference, chirp broadband interference and sinusoidal broadband interference [6]. The narrowband interference can be expressed as:

*N*

*s A* exp + *jf* 2πτ (1)

#### (τ) = ( jf 2πτ )

nbi

∑ *n*

$c n n =1$

Where, *f*<sub>*c*</sub> is the carrier frequency, *A*<sub>*n*</sub> is the amplitude, *f*<sub>*n*</sub> is the frequency offset, and *N* is the number of interference signals. The chirp modulation interference can be expressed as:

*N*

*s B* exp *f* <sub>*c*</sub> + *jk* πτ<sup>2</sup> (2)

(τ)=

# ( j 2πτ )

wbi<sub>cm</sub>

∑ *n*

$n n =1$

Where, *B*<sub>*n*</sub> is the amplitude, and *k*<sub>*n*</sub> is the chirp rate. The sinusoidal modulation interference can be represented as:

*N*

*s C* exp π *ft* + β<sub>*n*</sub>sin *ft*

( *t*)=

### ( j 2

( 2π)) (3)

wbi<sub>sm</sub>

∑ *n*

$c n n =1$

Where, *C*<sub>*n*</sub> is the amplitude, β is the modulation coefficient <sub>*n*</sub> and *f*<sub>*n*</sub> is the modulation frequency. According to the Bessel formula, sinusoidally modulated broadband interference can be expressed as:

*N*

*s t* 2π *ft* + β<sub>*n*</sub>sin π *ft*

( )=

exp(*j*

( 2 ))

## ( C )

wbi<sub>sm</sub>

∑ *n*

$c n n =1$

⎛ ⎞ (4) ⎛ *J*<sub>2</sub> <sub>*m*</sub> β<sub>*n*</sub> sin π *f t* + 2π *mf t* ⎞

( ) (2 )

$$
N m =∞ c n
$$

= ⎜ *C*<sub>*n*</sub> ⎜ ⎟⎟

$∑&#95;{n} =1 ∑&#95;{m}$ =−∞⎜

⎜ ⎟⎟ + *J*<sub>2</sub> <sub>*m*</sub> cos π *f t* + 2π *mf t*

##### ( β<sub>*n*</sub>) (2 )

*c n*

⎝ ⎝ ⎠⎠

*mk* +2 *k* ∞

( −1)

⎛⎞β<sub>*n*</sub> *J*<sub>2</sub> <sub>*m*</sub> Where,

( β<sub>*n*</sub>)=

. According to

∑

⎜⎟

$$
k =0
$$

*kmk* \!( +

)\!2⎝⎠

(4), sinusoidally modulated broadband interference is composed of a series of narrowband interferences, approximating a specific form of chirp modulated broadband interference. Formulas (1), (2), (4) can be uniformly expressed as:

*N*

*s D*<sub>*n*</sub>exp π *ft* + *j k* π *t*<sup>2</sup> (5)

( *t*)=

# ( j 2 )

*RFI*

∑

*c RFI n* =1

Where, *D*<sub>*n*</sub> is the amplitude, *k*<sub>*RFI*</sub>is the tuning rate. When *k*<sub>*RFI*</sub> is small, RFI is a narrowband interference, and when *k*<sub>*RFI*</sub> is large, RFI is a broadband interference. By conducting time-frequency analysis on equation (5), it can be found that: *fk*<sub>*RFI*</sub> = ⋅ *t* (6) From formula (6), it can be seen that the signal holds global characteristics on the time-frequency map, which inspires us to propose a Transformer network. Moreover, from the interference model in Equation (5), it can be seen that the
