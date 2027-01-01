# Microsoft Works 2000 fixture

`testWORKS2000.wps` is the unchanged 5,120-byte example attached by Antoni Mylka to [TIKA-779](https://issues.apache.org/jira/browse/TIKA-779). Apache Tika added it as a MIME detection fixture in [commit 17529470f5](https://github.com/apache/tika/commit/17529470f534107f17da6f5632d40c857f8886ee). The adjacent license and notice reproduce the text from that revision with trailing whitespace normalized.

The Git blob is `ff8a31ad75d672503d4b9336b798987f6ec9be7e`. Its SHA-256 is `d38c05306c6e1765d354a5ab005ffb11066af67abb6b80f72dca946cf2c309ae`.

Debian libwps 0.4.14’s `wps2text` independently read the file. Trimming each line and dropping blank lines gives one line of 12 words with SHA-256 `039b1c08373925b4d6dd8f34cd8695b72f92ac2faf33a9460cb42612cc2af1a7`.
