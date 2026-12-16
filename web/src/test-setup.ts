/**
 * Test environment shared by every frontend test.
 *
 * React Testing Library needs `act` to know it is in a test, and the component
 * tests stub `fetch` and `EventSource` rather than talking to a server, so the
 * cleanup below only covers what a failed assertion leaves behind.
 */

import { afterEach } from "vitest";
import { cleanup } from "@testing-library/react";

// jsdom has no layout, so the scrolling calls the page makes are missing.
// Defining them as no-ops keeps the behaviour under test (the guard that decides
// whether to scroll) rather than the browser API.
Element.prototype.scrollIntoView = function scrollIntoView() {};

afterEach(() => {
  cleanup();
});
