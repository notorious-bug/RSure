import { Controller } from "@hotwired/stimulus";

export default class extends Controller {
  async save(event) {
    const input = event.currentTarget;
    const enabled = input.checked;
    const token = document.querySelector('meta[name="csrf-token"]')?.content;
    input.disabled = true;
    try {
      const response = await fetch("/dashboard/preferences", {
        method: "PATCH",
        headers: { "Content-Type": "application/json", "X-CSRF-Token": token },
        body: JSON.stringify({ preferences: { cashflow_preview_enabled: enabled } }),
      });
      if (!response.ok) throw new Error("Unable to save preview preference");
      window.location.reload();
    } catch {
      input.checked = !enabled;
      input.disabled = false;
    }
  }
}
