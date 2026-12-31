Parquet files for `parquet_extraction.rs` and the reader's unit tests. `generate.py` writes them with
pyarrow from values made up for the tests, so they can be redistributed under the repository's license.

- `orchards`: text, numbers, a decimal and a date, with nulls.
- `every_type`: one value and one null of each scalar type.
- `int96`: the deprecated 96-bit timestamp.
- `nested`: a list and a struct beside scalar columns.
- `rows_*`: the same 40 rows in two row groups, in different encodings, codecs and page versions.
  `rows_brotli` uses a codec that is not supported.
- `decompression_bomb`: 64 MiB of zeros in about 2 KB.

Regenerate from this directory:

```sh
uv run generate.py
```
