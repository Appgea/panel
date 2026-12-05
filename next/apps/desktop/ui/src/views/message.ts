/**
 * `message` — what an agent sent the human, whole.
 *
 * Nothing is folded. Until 2026-11-15 a report was its title, with the words and the doors
 * behind a click, and the Inbox put two more clicks in front of that. Owner: "I have to tap 5
 * things to get the proper response, and I even don't see shit." So the title, the agent's
 * words, the media and the doors all show as the message arrives. Only a very long text is cut,
 * with one button for the rest. Panel also files the words to the brain (reports.rs).
 *
 * Media, in three deliberately different shapes:
 *   * images — a tile per shot, ratio taken from the picture itself, click for the lightbox.
 *   * audio  — an inline player, because a clip is short and hearing it is the review.
 *   * video  — a link, never a player. A clip long enough to matter deserves a real player with
 *     a scrubber, and an embedded one in a feed is a thing you accidentally start.
 */

import { invoke } from "@tauri-apps/api/core";
import { parsePlace, placeLabel } from "../deeplink";
import { plainText } from "../plain";
import { projectAssetUrl, projectImage } from "../project-assets";
import type { Payload, ViewRenderer } from "../types";
import { arr, el, obj, richProse, str } from "./dom";
import { showLightbox, type LightboxShot } from "./lightbox";

const named = (value: unknown, fallbackKey: string): Payload => {
  if (typeof value === "string") return { [fallbackKey]: value };
  return obj(value);
};

/** Tiles one message shows. Twelve fills 2, 3, 4 or 6 columns, like Review's batches. */
const GALLERY_MAX = 12;

const basename = (path: string): string => path.replaceAll("\\", "/").split("/").pop() || path;

/** The typed half of a report. Done is what a report usually says, so it gets no chip: only
 *  the states that are not done show. Unknown values render nothing. */
const OUTCOMES = new Map([
  ["progress", "in progress"],
  ["blocked", "blocked"],
  ["needs_decision", "needs you"],
]);

export const messageView: ViewRenderer = (payload, ctx): HTMLElement => {
  const root = el("article", "v v-message");
  const project = str(payload._panel_project);

  const head = el("header", "v-head");
  const eyebrow = el("i", "v-eyebrow", "agent report");
  // Where the full text went. Not a button: the companion is how you read a report, and a door
  // to a file outside every project would be a second, worse way to do it.
  const note = str(payload._panel_note);
  if (note) eyebrow.title = `filed to ${note}`;
  head.append(eyebrow);
  const heading = el("h3", "v-title");
  head.append(heading);
  const outcome = str(payload.outcome);
  if (OUTCOMES.has(outcome)) {
    head.append(el("span", `v-message-outcome is-${outcome}`, OUTCOMES.get(outcome)!));
  }
  root.append(head);

  heading.textContent = plainText(str(payload.title, "Message"));
  const words = str(payload.text, str(payload.report)).trim();
  if (words) root.append(...wholeText(words));

  /* ------------------------------------------------------------------ images */

  const images = arr(payload.images).map((item) => named(item, "path"));
  if (images.length && project) {
    const shots: LightboxShot[] = images
      .map((image) => ({ project, path: str(image.path), caption: str(image.caption) }))
      .filter((shot) => shot.path);
    const gallery = el("div", "v-message-gallery");
    // A report can carry a whole render run. Each tile loads its picture at once, so a report of
    // hundreds stuck the feed. The rest wait behind one tile that opens the lightbox there.
    shots.slice(0, GALLERY_MAX).forEach((shot, index) => {
      const figure = el("figure", "v-message-image");
      const preview = projectImage(project, shot.path, shot.caption || basename(shot.path));
      preview.classList.add("is-expandable");
      preview.title = "Click to expand — then 100% to read it";
      // The tile takes the picture's own shape. A fixed 4:3 crop of a phone grab showed the
      // status bar and nothing else, which is why a wall of screenshots read as unreadable.
      preview.addEventListener("load", () => {
        const w = preview.naturalWidth;
        const h = preview.naturalHeight;
        if (!w || !h) return;
        const ratio = Math.min(Math.max(w / h, 0.62), 1.9);
        figure.style.setProperty("--shot-ar", String(ratio));
        figure.classList.toggle("is-tall", ratio < 0.95);
      });
      preview.addEventListener("click", () => showLightbox(shots, index));
      figure.append(preview);
      figure.append(el("figcaption", undefined, shot.caption || basename(shot.path)));
      gallery.append(figure);
    });
    if (shots.length > GALLERY_MAX) {
      const more = el("button", "v-message-gallery-more", `+${shots.length - GALLERY_MAX} more`);
      more.type = "button";
      more.addEventListener("click", () => showLightbox(shots, GALLERY_MAX));
      gallery.append(more);
    }
    if (gallery.childElementCount) root.append(gallery);
  }

  /* ------------------------------------------------------------------- audio */

  const clips = arr(payload.audio).map((item) => named(item, "path"));
  if (clips.length && project) {
    const rack = el("div", "v-message-audio");
    for (const clip of clips) {
      const path = str(clip.path);
      if (!path) continue;
      const row = el("div", "v-message-clip");
      row.append(el("span", "v-message-clip-name", str(clip.caption, basename(path))));
      const player = el("audio") as HTMLAudioElement;
      player.controls = true;
      player.preload = "metadata";
      player.src = projectAssetUrl(project, path);
      row.append(player);
      rack.append(row);
    }
    if (rack.childElementCount) root.append(rack);
  }

  /* ------------------------------------------------------------------- video */

  const films = arr(payload.video).map((item) => named(item, "path"));
  if (films.length) {
    const rack = el("div", "v-message-video");
    for (const film of films) {
      const url = str(film.url);
      const path = str(film.path);
      if (!url && !path) continue;
      const label = str(film.caption, url ? url : basename(path));
      const open = el("button", "v-message-film") as HTMLButtonElement;
      open.type = "button";
      open.title = url || path;
      open.append(el("i", "v-message-film-play", "▶"));
      open.append(el("span", "v-message-film-name", label));
      open.append(el("i", "v-message-film-hint", url ? "opens in browser" : "opens in player"));
      open.addEventListener("click", () => {
        if (url) void invoke("open_link", { url });
        else void invoke("open_media", { project, path });
      });
      rack.append(open);
    }
    if (rack.childElementCount) root.append(rack);
  }

  /* ------------------------------------------------------------- things to open */

  const attachments = arr(payload.attachments).map((item) => named(item, "path"));
  const links = arr(payload.links).map((item) => named(item, "url"));
  // Everything this report made you look at or hear. Its Review opens on exactly these.
  const media = project ? [...images, ...clips, ...films].map((item) => str(item.path)).filter(Boolean) : [];
  if (attachments.length || links.length || media.length) {
    const rail = el("div", "v-message-attachments");
    rail.append(el("i", "v-message-attachments-cap", "Open"));
    /** A door that names its own kind. `node` is a <button> or an <a>; only the label differs. */
    const notate = (node: HTMLElement, kind: string, name: string): HTMLElement => {
      node.className = "v-message-attachment";
      node.dataset.kind = kind;
      node.append(el("i", "v-message-attachment-kind", kind));
      node.append(el("span", "v-message-attachment-name", name));
      return node;
    };
    const door = (kind: string, name: string, title: string, go: () => void): HTMLElement => {
      const button = el("button", undefined) as HTMLButtonElement;
      button.type = "button";
      button.title = title;
      button.addEventListener("click", go);
      return notate(button, kind, name);
    };
    // Reviewing what was made is the usual reason to open a report, so it is the first door.
    if (media.length) {
      const reviewDoor = door("Review", media.length === 1 ? basename(media[0]) : `${media.length} files`,
        "Review what this report made", () => ctx.openPlace({ to: "review" }, media));
      reviewDoor.classList.add("is-primary");
      rail.append(reviewDoor);
    }
    for (const attachment of attachments) {
      const path = str(attachment.path);
      const folder = str(attachment.kind, "file") === "folder";
      const button = el("button", undefined) as HTMLButtonElement;
      button.type = "button";
      button.title = path;
      button.addEventListener("click", () => {
        if (folder) void invoke("open_project_folder", { project, path });
        else ctx.openRef(path);
      });
      rail.append(notate(button, folder ? "Folder" : "File", str(attachment.label, basename(path))));
    }
    for (const link of links) {
      const url = str(link.url);
      if (!url) continue;
      const place = parsePlace(url);
      if (place) {
        // A bare `review` says what the Review door above already does.
        if (place.to === "review" && !place.path && media.length) continue;
        const { kind, name } = placeLabel(place);
        rail.append(door(kind, str(link.label, name), url, () => ctx.openPlace(place, media)));
        continue;
      }
      if (!/^https?:\/\//i.test(url)) {
        // Not a web page and not a Panel place: say so instead of a door that does nothing.
        const dead = notate(el("span", undefined), "Link", str(link.label, url));
        dead.classList.add("is-dead");
        dead.title = `${url}: not a web link or a Panel place (panel:review, panel:work:<path>, panel:git, panel:manager)`;
        rail.append(dead);
        continue;
      }
      const anchor = el("a", undefined) as HTMLAnchorElement;
      anchor.href = url;
      anchor.target = "_blank";
      anchor.rel = "noreferrer";
      anchor.title = url;
      let host = url;
      try {
        host = new URL(url).hostname || url;
      } catch {
        // Not a parseable URL — the raw string is still the most honest label available.
      }
      rail.append(notate(anchor, "Link", str(link.label, host)));
    }
    root.append(rail);
  }

  return root;
};

/** Past this a message is a document: it shows its start, and one button shows the rest. */
const LONG_TEXT = 1600;
const LONG_LINES = 24;

function wholeText(words: string): HTMLElement[] {
  const text = richProse(words, "v-message-text");
  if (words.length <= LONG_TEXT && words.split("\n").length <= LONG_LINES) return [text];
  text.classList.add("is-cut");
  const more = el("button", "v-message-more", "Show all") as HTMLButtonElement;
  more.type = "button";
  more.addEventListener("click", () => {
    more.textContent = text.classList.toggle("is-cut") ? "Show all" : "Show less";
  });
  return [text, more];
}
