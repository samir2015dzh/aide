// The look shared by the pages (#106's Fluent tokens, resources/*/element/color.json): sizes and a few pieces.

export const PAD = 16;
export const TITLE = 24;
export const BODY = 15;
export const SMALL = 13;
export const TINY = 12;
export const RADIUS = 8;
export const CARD_RADIUS = 12;

/** A page's large title. */
@Component
export struct PageTitle {
  text: string = '';

  build() {
    Text(this.text)
      .fontSize(TITLE)
      .fontWeight(FontWeight.Medium)
      .fontColor($r('app.color.text_1'))
      .padding({ left: PAD, right: PAD, top: 8, bottom: 4 })
      .width('100%')
  }
}

/** A list's section header ("需要你"). */
@Component
export struct SectionHeader {
  text: string = '';

  build() {
    Text(this.text)
      .fontSize(SMALL)
      .fontWeight(FontWeight.Medium)
      .fontColor($r('app.color.text_2'))
      .padding({ left: PAD, right: PAD, top: 16, bottom: 6 })
      .width('100%')
      .backgroundColor($r('app.color.surface_page'))
  }
}

/** A dot for online (green) or not (grey). */
@Component
export struct Dot {
  on: boolean = false;

  build() {
    Circle({ width: 8, height: 8 })
      .fill(this.on ? $r('app.color.success') : $r('app.color.text_disabled'))
      .margin({ right: 8 })
  }
}

/** Opens a detail page, replacing the current detail destination so Split mode never leaks stacked pages. */
export function openDetail(stack: NavPathStack, name: string): void {
  const names = stack.getAllPathName();
  if (names.length > 0 && names[names.length - 1] === name) return;
  if (names.length > 0) stack.replacePathByName(name, null);
  else stack.pushPathByName(name, null);
}
