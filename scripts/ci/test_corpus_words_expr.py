"""The subset of the GitHub expression language that the corpus-words job uses, for test_corpus_words_job.py.

This file holds no test. Its name matches the push filter of the workflow, so a change here runs the word check.
"""

from __future__ import annotations

import re

STATUS_CALLS = ("success", "always", "failure", "cancelled")
TOKEN = re.compile(r"\s*(?:(?P<text>'(?:[^']|'')*')|(?P<op>&&|\|\||==|!=|[!()])|(?P<name>[A-Za-z_][\w.]*))")
TEMPLATE = re.compile(r"\$\{\{(.*?)\}\}", re.DOTALL)


class Expression:
    """The subset of the GitHub expression language that the workflow uses.

    `&&` and `||` return an operand, as GitHub does. A context that the case does not hold is an error, and a missing
    key inside a context is null, so a step id that the workflow lacks reads as an empty output.
    """

    def __init__(self, source: str, context: dict, failed: bool = False) -> None:
        self.context = context
        self.failed = failed
        self.used_status = False
        self.tokens: list[tuple[str, str]] = []
        source = source.strip()
        pos = 0
        while pos < len(source):
            found = TOKEN.match(source, pos)
            if found is None or found.lastgroup is None:
                raise ValueError(f"cannot read {source[pos:]!r}")
            pos = found.end()
            self.tokens.append((found.lastgroup, found.group(found.lastgroup)))
        self.at = 0

    def peek(self) -> tuple[str, str]:
        return self.tokens[self.at] if self.at < len(self.tokens) else ("end", "")

    def take(self) -> tuple[str, str]:
        token = self.peek()
        self.at += 1
        return token

    def evaluate(self) -> object:
        value = self.parse_or()
        if self.peek()[0] != "end":
            raise ValueError(f"unread tokens from {self.peek()[1]!r}")
        return value

    def parse_or(self) -> object:
        left = self.parse_and()
        while self.peek() == ("op", "||"):
            self.take()
            right = self.parse_and()
            left = left or right
        return left

    def parse_and(self) -> object:
        left = self.parse_equal()
        while self.peek() == ("op", "&&"):
            self.take()
            right = self.parse_equal()
            left = right if left else left
        return left

    def parse_equal(self) -> object:
        left = self.parse_not()
        while self.peek() in (("op", "=="), ("op", "!=")):
            op = self.take()[1]
            right = self.parse_not()
            same = same_value(left, right)
            left = same if op == "==" else not same
        return left

    def parse_not(self) -> object:
        if self.peek() == ("op", "!"):
            self.take()
            return not self.parse_not()
        return self.parse_primary()

    def parse_primary(self) -> object:
        kind, text = self.take()
        if kind == "text":
            return text[1:-1].replace("''", "'")
        if kind == "op" and text == "(":
            value = self.parse_or()
            if self.take() != ("op", ")"):
                raise ValueError("a bracket is not closed")
            return value
        if kind != "name":
            raise ValueError(f"unexpected {text!r}")
        if self.peek() == ("op", "("):
            self.take()
            if self.take() != ("op", ")") or text not in STATUS_CALLS:
                raise ValueError(f"unknown call {text}")
            self.used_status = True
            return {"success": not self.failed, "always": True, "failure": self.failed, "cancelled": False}[text]
        if text in ("true", "false"):
            return text == "true"
        root, *path = text.split(".")
        node = self.context[root]
        for part in path:
            node = node.get(part) if isinstance(node, dict) else None
        return node


def same_value(left: object, right: object) -> bool:
    """GitHub compares strings without regard to case, and reads null as an empty string next to a string."""
    if isinstance(left, str) and isinstance(right, str):
        return left.lower() == right.lower()
    if left is None and isinstance(right, str):
        return right == ""
    if right is None and isinstance(left, str):
        return left == ""
    return left == right


def condition(source: str | None, context: dict, failed: bool) -> bool:
    """Whether a job or a step with this `if:` runs. Without a status call, GitHub adds `success()`."""
    if source is None:
        return not failed
    text = source.strip()
    if text.startswith("${{") and text.endswith("}}"):
        text = text[3:-2]
    expression = Expression(text, context, failed)
    value = expression.evaluate()
    return bool(value) if expression.used_status else bool(value) and not failed


def render(value: object, context: dict) -> object:
    """A `${{ }}` template in a string, as GitHub renders it."""
    if not isinstance(value, str):
        return value

    def one(found: re.Match[str]) -> str:
        result = Expression(found[1], context).evaluate()
        if result is None:
            return ""
        return str(result).lower() if isinstance(result, bool) else str(result)

    return TEMPLATE.sub(one, value)
