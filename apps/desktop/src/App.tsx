import { HudSurface } from "./surfaces/HudSurface";
import { QuickActionSurface } from "./surfaces/QuickActionSurface";
import { StudioSurface } from "./surfaces/StudioSurface";

export function resolveSurface(search: string): "main" | "hud" | "quick-action" {
  const params = new URLSearchParams(search);
  const surface = params.get("surface");
  if (surface === "hud") return "hud";
  if (surface === "quick-action") return "quick-action";
  return "main";
}

export function App() {
  const surface = resolveSurface(window.location.search);
  if (surface === "hud") return <HudSurface />;
  if (surface === "quick-action") return <QuickActionSurface />;
  return <StudioSurface />;
}

export default App;
