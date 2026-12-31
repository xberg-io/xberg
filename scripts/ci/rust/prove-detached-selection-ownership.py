"""Print bounded scalar receipts from the detached ownership test binaries."""

import re
import sys
from pathlib import Path

TARGET = "xberg::pdf::ocr::detached_selection_proof"
FIELDS = {
    "selection": (
        "page",
        "requested",
        "scale_only",
        "primary",
        "compared_table_identity",
        "changed_table_identity",
        "selected",
        "selected_stock",
        "typed_receipt",
        "typed_size",
        "preprocess_agrees",
        "typed_turn",
    ),
    "placement": (
        "page",
        "detached",
        "primary",
        "tall",
        "stock",
        "table_already_in_render",
        "placed",
        "tables",
        "rotation_undone",
    ),
    "source strips": ("page", "replaced"),
}
COUNTS = {"page", "typed_turn", "tables"}


def require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def parse(log: str, cases: tuple[str, ...]) -> dict[str, dict[str, list[dict[str, str]]]]:
    lines = [line.partition(TARGET + ": ")[2] for line in log.splitlines() if TARGET + ": " in line]
    require(len(lines) <= 64, "proof trace exceeded its receipt bound")
    result: dict[str, dict[str, list[dict[str, str]]]] = {}
    case = ""
    for line in lines:
        if line.startswith("case "):
            case = line.removeprefix("case ").strip()
            require(case in cases and case not in result, "unexpected or repeated case")
            result[case] = {stage: [] for stage in FIELDS}
            continue
        for stage, names in FIELDS.items():
            if line.startswith(stage + " "):
                require(bool(case), "producer evidence preceded case attribution")
                fields = dict(re.findall(r"\b([a-z_]+)=(\d+|true|false)\b", line))
                require(fields.keys() == set(names), f"{case}: unexpected {stage} fields")
                for name, value in fields.items():
                    require(value.isdecimal() == (name in COUNTS), f"{case}: invalid {stage} field")
                result[case][stage].append(fields)
                print(
                    f"case={case} stage={stage.replace(' ', '_')} "
                    + " ".join(f"{name}={fields[name]}" for name in names)
                )
                break
    require(tuple(result) == cases, "missing exact case markers")
    return result


def summarize(case: str, stages: dict[str, list[dict[str, str]]]) -> None:
    selection, placement = stages["selection"], stages["placement"]
    require(any(row["selected"] == "true" for row in selection), f"{case}: no selected read receipt")
    require(any(row["tables"] != "0" for row in placement), f"{case}: no table placement receipt")
    changed = sum(row["primary"] == row["changed_table_identity"] == "true" for row in selection)
    double = sum(row["primary"] == row["table_already_in_render"] == row["placed"] == "true" for row in placement)
    if case == "upright":
        require(
            any(row["requested"] == row["scale_only"] == row["primary"] == "true" for row in selection),
            "upright: no primary scale-only eligibility",
        )
        require(
            any(row["detached"] == row["primary"] == row["placed"] == "true" for row in placement),
            "upright: primary placement did not fire",
        )
        require(changed == double == 0, "upright: control unexpectedly changed ownership")
    else:
        require(
            any(row["typed_turn"] in {"90", "180", "270"} for row in selection)
            or any(row["rotation_undone"] == "true" for row in placement),
            f"{case}: selected turn evidence missing",
        )
    joined = len(selection) == len(placement) == 1 and selection[0]["page"] == placement[0]["page"]
    print(
        f"case={case} selected_rows={len(selection)} placement_rows={len(placement)} "
        f"eligible_primary_replacement_rows={changed} double_placement_rows={double} "
        f"same_page_unique_pair={str(joined).lower()}"
    )


def main() -> None:
    if sys.argv[1:] == ["--missing-trace-control"]:
        try:
            parse("", ("upright",))
        except ValueError as error:
            require(str(error) == "missing exact case markers", "wrong refusal")
            print("missing trace rejected")
            return
        raise ValueError("the missing-trace control passed")
    require(len(sys.argv) == 3, "usage: prove-detached-selection-ownership.py UPRIGHT_LOG SIDEWAYS_LOG")
    for arg, cases in zip(sys.argv[1:], (("upright",), ("explicit", "implicit")), strict=True):
        parsed = parse(Path(arg).read_text(errors="replace"), cases)
        for case, stages in parsed.items():
            summarize(case, stages)


if __name__ == "__main__":
    main()
