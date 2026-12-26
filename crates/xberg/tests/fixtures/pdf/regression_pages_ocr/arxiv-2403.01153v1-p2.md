related research and the study's rationale. Section III describes the localization system and CSI data preprocessing, including the CSI-ResNet and transfer learning approach. Section IV presents experimental methodologies and analyses. Section V concludes with a summary of findings and contributions.

II. RELATED WORK

- A. Indoor Localization In the realm of WiFi-based indoor localization, two primary technologies prevail: model-based and fingerprint-based localization [14]. Model-based approaches typically employ geometric measurements to determine the position relative to several known Access Points (APs). This category includes methods like centroid localization and techniques based on Angle of Arrival (AoA) and Time of Arrival (ToA) [15], [16]. However, these approaches generally necessitate users to carry communication devices capable of connecting with known APs, which may not always be feasible in certain indoor scenarios. In contrast to model-based approaches, fingerprint-based methods in WiFi indoor localization incorporate advanced neural network algorithms. Early studies extensively used RSS due to its ease of access in hardware. Despite initial advancements like the Radar system using RSS, the fluctuating nature of RSS values, influenced by multipath fading and shadowing, limits the precision of RSS-based localization, impacting the overall effectiveness of these systems [17]–[19]. Compared to traditional RSS methods, CSI exhibits significant advantages in indoor localization. CSI provides richer, subcarrier-level information crucial for capturing signal propagation characteristics in complex indoor scenarios. Wu et al. [20] first applied CSI to fine-grained indoor positioning, establishing a model linking CSI with physical distances and achieving precise positioning through trilateration. Furthermore, Zhou et al. expanded this domain with the HRC algorithm, combining RSS and CSI granularity to create a comprehensive fingerprint database to reduce data dimensions for efficient position estimation [21]. Zhang et al. [22] were pioneers in applying Long Short- Term Memory (LSTM) networks to CSI-based indoor localization, leveraging the temporal features of CSI for precise positioning. Following this, Wang et al. [10] enhanced the efficiency and accuracy of utilizing temporal features by integrating Convolutional Neural Networks (CNNs) with Bidirectional Gated Recurrent Units (BGRUs). Additionally, Tian et al. [23] employed Bidirectional LSTM (BLSTM) networks for multidimensional recognition of location and activities, thereby increasing the precision of localization.
- B. Motivation Current indoor localization research, predominantly singleuser oriented, neglects multi-user environment complexities, which leads to accuracy issues in conventional systems due to user characteristic similarities. Furthermore, calibrating phase offsets in WiFi RF chains across diverse deployments remains challenging [24], [25]. Moreover, high-precision positioning algorithms, reliant on temporal CSI signals, face accuracy challenges due to inherent data instability, such as packet loss [23]. Additionally, transferability issues are the key to fingerprinting methods. Our work integrates an automated phase compensation method with a dual-channel CSI-ResNet framework, redefining multi-user positioning into a multi-label prediction task and boosting accuracy. We address temporal CSI instability by using single-packet CSI, reducing disturbances [23]. Additionally, a nuclear norm-based pre-training strategy is implemented, enhancing our model's swift adaptability and consistent performance in new scenarios.

Data collection and preprocessing . CSI-ResNet Model predict for single person & -)) mo ( & J Original CSI data Offline c \~ Position 1 | Softmax oe s Receive Antenna 051 Amps Linear =\~ Model predict for multi-people Feature Map ° @ Transmit Antenna emt & bal f vet 3" i [ya i (Re y Re j 2 F A . | ‘ . . . . o Transmit- L | ok & 4 ar a a Receive sean zpeaedageee® 3] 3 & & & sft) s =z Position 1 S ae Imaginary Antenna Pair a g - position 2 i i rq ition | Calibration & preprocessing Online Real Sub-Carriers | /|2 we ositio sos s.anpte ws celarpaine Transfer to other scenarios — Fe \>\<)

Fig. 1. Proposed localization system architecture.

III. SYSTEM MODEL

The proposed localization system is illustrated in Fig. 1. During the offline, CSI data are collected and preprocessed to create a fingerprint database, which is then used to train a CSI-ResNet for online multi-person localization. CSI signals in wireless channels, as outlined in [23], are a blend of static and dynamic multipath elements. Static components stem from structural reflections, while dynamic ones arise from human movements. Our study classifies user characteristics into positional attributes and limb movements. Fig. 2 demonstrates that while CSI data reliably indicate position, limb motion reflections are discernible only during activity, emphasizing the distinct effects of human presence and motion on CSI.

500 50

CSI Amplitude CSI\! Amplitude

2500 3000

CSI amplitude fluctuations

2500 caused by human movement

2000 vf 4 N

2000

g oO

Amplitude Amplitude 1500 |i

1000

1000

400 500 100 200 300 400 500

(b)

Fig. 2. CSI amplitude in two different scenarios. (a) CSI Measured in an Empty Room. (b) CSI Measured in a Room with Occupants.

Consequently, the received CSI can be mathematically represented as:

$$
H(f,t)=H_{s}(f,t)+H_{m}(f,t)+H_{n}(f,t)
$$

(1)
