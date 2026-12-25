import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import App, { resolveSurface } from "../App";

describe("VoiceLayer Desktop Surfaces", () => {
  it("routes window surfaces by query parameter", () => {
    expect(resolveSurface("")).toBe("main");
    expect(resolveSurface("?surface=hud")).toBe("hud");
    expect(resolveSurface("?surface=quick-action")).toBe("quick-action");
  });

  it("renders Studio surface and switches across navigation tabs", async () => {
    window.history.pushState({}, "", "/");
    render(<App />);

    expect(await screen.findByText("Live Dictation Studio")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Models" }));
    expect(await screen.findByText("Local Model Manager")).toBeInTheDocument();
    expect(screen.getByText(/Whisper Large v3 Turbo/i)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "History" }));
    expect(await screen.findByText("Transcript & Workflow History")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Doctor" }));
    expect(await screen.findByText("System Doctor & Permissions")).toBeInTheDocument();
  });

  it("renders floating HUD capsule surface", () => {
    window.history.pushState({}, "", "/?surface=hud");
    render(<App />);
    expect(screen.getByLabelText("Live microphone audio spectrum")).toBeInTheDocument();
    expect(screen.getByTitle("Stop & inject")).toBeInTheDocument();
  });

  it("renders Quick Action surface and runs selection rewrite", async () => {
    window.history.pushState({}, "", "/?surface=quick-action");
    render(<App />);

    expect(await screen.findByText("Selection Quick Action")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Shorter" }));

    await waitFor(() => {
      expect(screen.getByText(/Refactor the daemon to Rust/i)).toBeInTheDocument();
    });
  });
});
