// A picture in the text of a message or signature. `src` is what's kept: `cid:` and a file of
// the draft, or a data URI in a signature (see pictures.rs). What's on screen is always a
// data URI, which `load` gets for a `cid:` one.
import { Node } from "@tiptap/core";

const DATA = /^data:image\/(png|jpeg|gif|webp);base64,/;

export const PictureNode = Node.create<{
  /** A draft's picture as a data URI, by its content id. */
  load: (cid: string) => Promise<string>;
  /** Whether there's such a picture. One copied from another message isn't in this one. */
  has: (cid: string) => boolean;
}>({
  name: "picture",
  group: "inline",
  inline: true,
  draggable: true,

  addOptions: () => ({ load: () => Promise.reject(new Error("no pictures here")), has: () => false }),

  addAttributes: () => ({ src: { default: null }, alt: { default: "" }, width: { default: null } }),

  parseHTML() {
    return [
      {
        tag: "img[src]",
        getAttrs: (el) => {
          const src = el.getAttribute("src") ?? "";
          return DATA.test(src) || (src.startsWith("cid:") && this.options.has(src.slice(4))) ? null : false;
        },
      },
    ];
  },

  renderHTML: ({ HTMLAttributes }) => ["img", HTMLAttributes],

  addNodeView() {
    return ({ node }) => {
      const img = document.createElement("img");
      const src: string = node.attrs.src ?? "";
      img.dataset.testid = "text-picture";
      img.alt = node.attrs.alt || "Picture";
      if (node.attrs.width) img.width = Number(node.attrs.width);
      if (src.startsWith("cid:")) this.options.load(src.slice(4)).then((data) => (img.src = data), () => {});
      else img.src = src;
      return { dom: img };
    };
  },
});
