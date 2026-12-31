# /// script
# dependencies = ["pyarrow"]
# ///
"""Write the Parquet fixtures in this directory. Run with `uv run generate.py`.

Every value is made up for these tests, so the files can be redistributed under the repository's license.
"""

import datetime as dt
import decimal
import uuid
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq

HERE = Path(__file__).parent
ROWS = 40

ORCHARDS = pa.table(
    {
        "plot": pa.array([1, 2, 3], pa.int32()),
        "orchard": pa.array(["North|Ridge", None, "Obstgarten Süd"], pa.string()),
        "trees": pa.array([120, 85, None], pa.uint16()),
        "yield_tonnes": pa.array([12.5, None, 7.25], pa.float64()),
        "irrigated": pa.array([True, False, None], pa.bool_()),
        "price": pa.array([decimal.Decimal("1234.50"), decimal.Decimal("-0.05"), None], pa.decimal128(9, 2)),
        "surveyed": pa.array([dt.date(2026, 4, 1), dt.date(1969, 12, 31), None], pa.date32()),
    }
)


def every_type() -> pa.Table:
    moment = dt.datetime(2026, 4, 1, 9, 30, 5, 250_000, tzinfo=dt.UTC)
    return pa.table(
        {
            "i8": pa.array([-8, None], pa.int8()),
            "u8": pa.array([255, None], pa.uint8()),
            "u32": pa.array([4_294_967_295, None], pa.uint32()),
            "i64": pa.array([-(2**63), None], pa.int64()),
            "u64": pa.array([2**64 - 1, None], pa.uint64()),
            "f16": pa.array([1.5, None], pa.float16()),
            "f32": pa.array([0.1, None], pa.float32()),
            "f64": pa.array([float("nan"), None], pa.float64()),
            "dec_wide": pa.array([decimal.Decimal("-12345678901234567890123456789.012"), None], pa.decimal128(38, 3)),
            "dec_256": pa.array([decimal.Decimal(10**50 + 1), None], pa.decimal256(60, 0)),
            "time_ms": pa.array([dt.time(1, 2, 3, 4_000), None], pa.time32("ms")),
            "time_ns": pa.array([dt.time(23, 59, 59), None], pa.time64("ns")),
            "ts_ms": pa.array([moment.replace(tzinfo=None), None], pa.timestamp("ms")),
            "ts_us_utc": pa.array([moment, None], pa.timestamp("us", "UTC")),
            "ts_ns": pa.array([-1, None], pa.timestamp("ns")),
            "binary": pa.array([b"\x00\x01\xff", None], pa.binary()),
            "fixed": pa.array([b"\x00\x01", None], pa.binary(2)),
            "uuid": pa.array([uuid.UUID("12345678-9abc-def0-1234-56789abcdef0").bytes, None], pa.uuid()),
            "nothing": pa.array([None, None], pa.null()),
        }
    )


def long_table() -> pa.Table:
    """Enough rows for runs, several pages and two row groups."""
    rows = range(ROWS)
    return pa.table(
        {
            "id": pa.array([1_000 + 7 * i for i in rows], pa.int64()),
            "small": pa.array([None if i % 5 == 0 else i - 20 for i in rows], pa.int32()),
            "code": pa.array([None if i % 7 == 0 else f"plot-{i // 10}-{i}" for i in rows], pa.string()),
            "ratio": pa.array([i / 4 for i in rows], pa.float64()),
            "flag": pa.array([i % 3 == 0 for i in rows], pa.bool_()),
        }
    )


def main() -> None:
    small = {"write_statistics": False, "store_schema": False}
    pq.write_table(ORCHARDS, HERE / "orchards.parquet", compression="snappy", **small)
    pq.write_table(every_type(), HERE / "every_type.parquet", compression="none", version="2.6", **small)
    pq.write_table(
        pa.table(
            {
                "ts": pa.array(
                    [dt.datetime(2026, 4, 1, 9, 30, 5, tzinfo=dt.UTC).replace(tzinfo=None), None], pa.timestamp("us")
                )
            }
        ),
        HERE / "int96.parquet",
        use_deprecated_int96_timestamps=True,
        **small,
    )
    pq.write_table(
        pa.table(
            {
                "id": pa.array([1, 2], pa.int32()),
                "tags": pa.array([["a", "b"], []], pa.list_(pa.string())),
                "site": pa.array([{"lat": 1.0, "lon": 2.0}, None]),
                "note": pa.array(["first", "second"]),
            }
        ),
        HERE / "nested.parquet",
        **small,
    )

    # 64 MiB of zeros in a few kilobytes.
    pq.write_table(
        pa.table({"zeros": pa.array([bytes(64 * 1024 * 1024)], pa.binary())}),
        HERE / "decompression_bomb.parquet",
        compression="zstd",
        use_dictionary=False,
        **small,
    )

    paged = {**small, "row_group_size": 25, "data_page_size": 64, "write_batch_size": 8}
    for name, options in {
        "dictionary_snappy_v1": {"compression": "snappy"},
        "dictionary_zstd_v2": {"compression": "zstd", "data_page_version": "2.0"},
        "plain_gzip_v1": {"compression": "gzip", "use_dictionary": False},
        "plain_none_v2": {"compression": "none", "use_dictionary": False, "data_page_version": "2.0"},
        "delta_zstd_v2": {
            "compression": "zstd",
            "data_page_version": "2.0",
            "use_dictionary": False,
            "column_encoding": {
                "id": "DELTA_BINARY_PACKED",
                "small": "DELTA_BINARY_PACKED",
                "code": "DELTA_BYTE_ARRAY",
                "ratio": "BYTE_STREAM_SPLIT",
                "flag": "RLE",
            },
        },
        "delta_length_v1": {
            "compression": "none",
            "use_dictionary": False,
            "column_encoding": {
                "id": "BYTE_STREAM_SPLIT",
                "small": "BYTE_STREAM_SPLIT",
                "code": "DELTA_LENGTH_BYTE_ARRAY",
                "ratio": "PLAIN",
                "flag": "PLAIN",
            },
        },
        "brotli": {"compression": "brotli"},
    }.items():
        pq.write_table(long_table(), HERE / f"rows_{name}.parquet", **paged, **options)


if __name__ == "__main__":
    main()
