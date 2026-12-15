import { Controller } from "@hotwired/stimulus";

export default class extends Controller {
  static targets = ["button"];

  connect() {
    this.sync = this.sync.bind(this);
    this.groups.forEach((group) => group.addEventListener("toggle", this.sync));
    this.sync();
  }

  disconnect() {
    this.groups.forEach((group) => group.removeEventListener("toggle", this.sync));
  }

  get groups() {
    return Array.from(this.element.querySelectorAll("details[data-group-key]"));
  }

  toggleAll() {
    const open = this.groups.every((group) => group.open);
    this.groups.forEach((group) => { group.open = !open; });
    this.sync();
  }

  sync() {
    if (!this.hasButtonTarget) return;
    const open = this.groups.every((group) => group.open);
    const button = this.buttonTarget;
    button.setAttribute("aria-expanded", String(open));
    button.setAttribute("aria-label", open ? button.dataset.collapseLabel : button.dataset.expandLabel);
    button.querySelectorAll("[data-icon]").forEach((icon) => {
      icon.hidden = icon.dataset.icon !== (open ? "collapse" : "expand");
    });
  }
}
