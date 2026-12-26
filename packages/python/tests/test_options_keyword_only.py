import pytest
from xberg.options import LayoutDetectionConfig


def test_option_dataclass_refuses_a_positional_argument() -> None:
    with pytest.raises(TypeError):
        LayoutDetectionConfig("always")  # type: ignore[misc]


def test_option_dataclass_accepts_the_same_value_by_name() -> None:
    assert LayoutDetectionConfig(strategy="always").strategy == "always"
