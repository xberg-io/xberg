# Publisher Quill fixture

The test `publisher_extracts_the_creator_submitted_apache_fixture` includes the original `testPUBLISHER.pub`. The contributed file is redistributed with the Apache 2.0 license and upstream notice in this directory.

- Source file at the [Apache Tika import commit](https://github.com/apache/tika/blob/4a8ca9ce9882174184a149222ee35fbb5a65231d/tika-parsers/src/test/resources/test-documents/testPUBLISHER.pub).
- Nick Burch submitted the document as a test attachment in [TIKA-362](https://issues.apache.org/jira/browse/TIKA-362). The [accompanying Tika test](https://github.com/apache/tika/blob/4a8ca9ce9882174184a149222ee35fbb5a65231d/tika-parsers/src/test/java/org/apache/tika/parser/microsoft/PublisherParserTest.java) also identifies Nick Burch as its embedded document author.
- License: [Apache License 2.0](https://github.com/apache/tika/blob/4a8ca9ce9882174184a149222ee35fbb5a65231d/LICENSE.txt), including the terms for submitted contributions in section 5. See the [original NOTICE](https://github.com/apache/tika/blob/4a8ca9ce9882174184a149222ee35fbb5a65231d/NOTICE.txt).
- Original unmodified file. Git blob `2397b9d01cfa159de2f73cf5c990d9698eb69567`, SHA-256 `2606f530052a818c7949b88c9bf245dbc0a74ddc6b5a60004f37b387fe4b955d`, 65,536 bytes.

Its root `Contents` signature is `E8 AC 2C 00`, and `/Quill/QuillSub/CONTENTS` has the ASCII `CHNKINK` header followed by one space and one UTF-16LE `TEXT` descriptor. `/Escher/EscherStm` establishes the OfficeArt layout family. The test checks the published anchors and byte/file output parity without printing the document text.
