/**
 * Test environment shared by every frontend test.
 *
 * React Testing Library needs `act` to know it is in a test, and the component
 * tests stub `fetch` and `EventSource` rather than talking to a server, so the
 * cleanup below only covers what a failed assertion leaves behind.
 */

import { afterEach } from "vitest";
import { cleanup, configure } from "@testing-library/react";

// These tests drive the whole page through several chained requests, and the
// suite runs a dozen jsdom environments at once on a slow host. The default
// one-second `findBy` window is short enough that a loaded machine fails a test
// that is merely waiting for the second request, which reads as a real
// regression the next time it is run alone.
configure({ asyncUtilTimeout: 4000 });

// jsdom has no layout, so the scrolling calls the page makes are missing.
// Defining them as no-ops keeps the behaviour under test (the guard that decides
// whether to scroll) rather than the browser API.
Element.prototype.scrollIntoView = function scrollIntoView() {};

afterEach(() => {
  cleanup();
});
