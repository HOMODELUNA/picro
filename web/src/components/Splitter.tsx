/**
 * A drag handle between two panes.
 *
 * Two panes that share a screen are never both the right size: one holds a list
 * of names, the other the file you are reading. Dragging the line between them
 * is the simplest way to say which one needs the room today.
 *
 * The handle is a real `separator` in the accessibility tree, so it is reachable
 * by keyboard too: the arrow keys move it, Home and End give the space to one
 * pane or the other. A pointer drag follows the pointer in whole pixels; the
 * caller decides what those pixels mean for its panes.
 */

import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";

/** How far one arrow-key press moves the divider, in pixels. */
const STEP = 24;

/**
 * Which way the divider between two panes runs.
 *
 * `vertical` is the line between two side-by-side panes: it is tall and drags
 * left and right. `horizontal` is the line between two stacked panes: it is wide
 * and drags up and down. The name describes the line, as `aria-orientation`
 * does, not the drag.
 */
export type SplitterAxis = "horizontal" | "vertical";

export function Splitter({
  axis,
  label,
  position,
  min,
  max,
  onMove,
  onStep,
  onEdge,
}: {
  axis: SplitterAxis;
  label: string;
  /** The current position of the divider, for the separator's `aria-valuenow`. */
  position: number;
  min: number;
  max: number;
  /** A drag moved the divider to `value` pixels along its axis. */
  onMove: (value: number) => void;
  /** A keyboard press asked for a step of `delta` pixels. */
  onStep: (delta: number) => void;
  /** Home/End: give the space to the first or the last pane. */
  onEdge: (edge: "start" | "end") => void;
}) {
  const [dragging, setDragging] = useState(false);
  // The pointer's position when the drag started, and the divider's position
  // then: a drag is a delta, so the pane cannot jump to the pointer.
  const origin = useRef({ pointer: 0, value: 0 });

  // A vertical line sits between side-by-side panes, so it moves sideways.
  const coordinate = useCallback(
    (event: PointerEvent<HTMLDivElement>) => (axis === "vertical" ? event.clientX : event.clientY),
    [axis],
  );

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    // Only the primary button drags; a right click is a context menu, not a
    // resize.
    if (event.button !== 0) {
      return;
    }
    origin.current = { pointer: coordinate(event), value: position };
    setDragging(true);
    event.currentTarget.setPointerCapture?.(event.pointerId);
    event.preventDefault();
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (!dragging) {
      return;
    }
    const delta = coordinate(event) - origin.current.pointer;
    onMove(origin.current.value + delta);
  };

  const endDrag = (event: PointerEvent<HTMLDivElement>) => {
    if (!dragging) {
      return;
    }
    setDragging(false);
    event.currentTarget.releasePointerCapture?.(event.pointerId);
  };

  // A drag that leaves the window would otherwise keep `dragging` set forever,
  // so a lost pointer ends it too. While dragging, the page must not select text
  // under the pointer or show the wrong cursor: a resize is not a highlight.
  useEffect(() => {
    if (!dragging) {
      return;
    }
    const stop = () => setDragging(false);
    const cursor = axis === "vertical" ? "col-resize" : "row-resize";
    const previous = document.body.style.cursor;
    document.body.style.cursor = cursor;
    document.body.style.userSelect = "none";
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
    return () => {
      document.body.style.cursor = previous;
      document.body.style.userSelect = "";
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
    };
  }, [dragging, axis]);

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const back = axis === "vertical" ? "ArrowLeft" : "ArrowUp";
    const forward = axis === "vertical" ? "ArrowRight" : "ArrowDown";
    switch (event.key) {
      case back:
        event.preventDefault();
        onStep(-STEP);
        break;
      case forward:
        event.preventDefault();
        onStep(STEP);
        break;
      case "Home":
        event.preventDefault();
        onEdge("start");
        break;
      case "End":
        event.preventDefault();
        onEdge("end");
        break;
      default:
        break;
    }
  };

  const value = Math.min(Math.max(Math.round(position), min), Math.max(min, max));

  return (
    <div
      role="separator"
      aria-orientation={axis}
      aria-label={label}
      aria-valuenow={value}
      aria-valuemin={min}
      aria-valuemax={Math.max(min, max)}
      tabIndex={0}
      className={`splitter splitter-${axis}${dragging ? " dragging" : ""}`}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      onKeyDown={onKeyDown}
    />
  );
}
