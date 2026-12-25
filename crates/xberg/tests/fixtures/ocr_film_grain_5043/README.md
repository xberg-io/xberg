# Film-grain scan (#5043)

`grain-18.pdf` is written by the checked-in `grain_scan.py` with
`GRAIN=18` (`python3 grain_scan.py grain-18.pdf 18`) (SHA-256
`6f16f4a3dbc4bbb8bade7fde242d5dc7977d15efe430cbc417c76aa8f72eb82b`).
It is a one-page 150-DPI scan of six printed lines with Gaussian film grain of
standard deviation 18 grey levels. The unbinarized second read took the grain for
thousands of letter fragments before #5043 was fixed; the six lines themselves
are also in the first read.

It needs Python 3 and Poppler's `pdftoppm`.
