"""Executable example for the concert RFC. All observations are synthetic."""

from __future__ import annotations

import unittest
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from graphlib import CycleError, TopologicalSorter
from itertools import permutations
from typing import NamedTuple


class Event(NamedTuple):
    parents: tuple[str, ...]
    kind: str


EVENTS = {
    "K": Event((), "candidate"),
    "a": Event(("K",), "approval"),
    "r": Event(("K",), "rejection"),
    "p": Event((), "requires-fresh-check"),
    "f": Event(("K", "a"), "fresh-check-of-approval"),
}
VISIBLE = frozenset(("K", "p", "a"))
USED = frozenset(("K", "a"))
FRESH = frozenset(("f",))
REJECTION = frozenset(("r",))


@dataclass(frozen=True)
class Findings:
    """Independent predicates for a complete cut."""

    rejection_visible: bool
    fresh_approval_used: bool

    @property
    def justified(self) -> bool:
        return self.fresh_approval_used and not self.rejection_visible


def audit(
    deliveries: Iterable[tuple[str, Event]],
    cut: frozenset[str],
    inputs: frozenset[str],
    *,
    complete: bool = True,
    expected: Mapping[str, Event] = EVENTS,
) -> Findings | None:
    """Return None for indeterminate evidence. Ignore mirror extras outside V."""
    if not complete or not inputs <= cut or not {"K", "p"} <= cut:
        return None
    records: dict[str, Event] = {}
    for key, event in deliveries:
        if key in cut:
            if key in records and records[key] != event:
                return None
            records[key] = event
    if records.keys() != cut or any(
        parent not in cut for event in records.values() for parent in event.parents
    ):
        return None
    try:
        TopologicalSorter({k: v.parents for k, v in records.items()}).prepare()
    except CycleError:
        return None
    if any(expected.get(k) != v for k, v in records.items()):
        return None
    return Findings("r" in cut, USED | FRESH <= inputs)


class Replay(unittest.TestCase):
    def test_order_and_duplicates(self) -> None:
        for order in permutations(EVENTS.items()):
            self.assertEqual(
                audit(order + order, VISIBLE, USED), Findings(False, False)
            )

    def test_rejection_crosses_boundary(self) -> None:
        self.assertEqual(
            audit(EVENTS.items(), VISIBLE | REJECTION, USED), Findings(True, False)
        )

    def test_visibility_is_not_use(self) -> None:
        cut = VISIBLE | FRESH
        self.assertEqual(audit(EVENTS.items(), cut, USED), Findings(False, False))
        result = audit(EVENTS.items(), cut, USED | FRESH)
        self.assertEqual(result, Findings(False, True))
        self.assertTrue(result and result.justified)

    def test_visible_rejection_preserves_freshness_finding(self) -> None:
        cut = VISIBLE | REJECTION | FRESH
        for inputs, fresh in ((USED, False), (USED | FRESH, True)):
            result = audit(EVENTS.items(), cut, inputs)
            self.assertEqual(result, Findings(True, fresh))
            self.assertFalse(result and result.justified)

    def test_future_input(self) -> None:
        self.assertIsNone(audit(EVENTS.items(), VISIBLE, USED | FRESH))

    def test_missing_record(self) -> None:
        self.assertIsNone(audit([], VISIBLE, USED))

    def test_unclosed_cut(self) -> None:
        self.assertIsNone(
            audit(EVENTS.items(), (VISIBLE | FRESH) - {"a"}, frozenset(("K",)))
        )

    def test_gap(self) -> None:
        self.assertIsNone(audit(EVENTS.items(), VISIBLE, USED, complete=False))

    def test_collision(self) -> None:
        self.assertIsNone(audit([*EVENTS.items(), ("a", EVENTS["r"])], VISIBLE, USED))

    def test_cycle(self) -> None:
        altered = dict(EVENTS, K=Event(("a",), "candidate"))
        self.assertIsNone(audit(altered.items(), VISIBLE, USED, expected=altered))


if __name__ == "__main__":
    unittest.main(verbosity=2)
