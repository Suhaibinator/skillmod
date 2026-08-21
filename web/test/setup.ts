import "@testing-library/jest-dom/vitest";

class ResizeObserverStub {
  observe() {}
  unobserve() {}
  disconnect() {}
}

Object.defineProperty(globalThis, "ResizeObserver", {
  value: ResizeObserverStub,
  writable: true,
});

if (!("PointerEvent" in globalThis)) {
  Object.defineProperty(globalThis, "PointerEvent", {
    value: MouseEvent,
    writable: true,
  });
}
