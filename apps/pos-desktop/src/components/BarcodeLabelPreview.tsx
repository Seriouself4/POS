import { useMemo } from 'react';
import { buildBarcodeLabelLayout } from '../lib/barcodeSvg';

export interface BarcodeLabelPreviewProps {
  barcode: string;
  labelText?: string | null;
  name: string;
  size?: string | null;
  priceCents: number;
  className?: string;
}

interface BarRun {
  x: number;
  width: number;
}

function collapseBarRuns(pattern: string, startX: number, moduleWidth: number): BarRun[] {
  const runs: BarRun[] = [];
  let i = 0;
  while (i < pattern.length) {
    if (pattern.charCodeAt(i) === 49) {
      let end = i + 1;
      while (end < pattern.length && pattern.charCodeAt(end) === 49) {
        end++;
      }
      runs.push({
        x: startX + i * moduleWidth,
        width: (end - i) * moduleWidth,
      });
      i = end;
    } else {
      i++;
    }
  }
  return runs;
}

function textAnchorFor(align: 'left' | 'center' | 'right'): 'start' | 'middle' | 'end' {
  if (align === 'center') return 'middle';
  if (align === 'right') return 'end';
  return 'start';
}

export function BarcodeLabelPreview({
  barcode,
  labelText,
  name,
  size,
  priceCents,
  className,
}: BarcodeLabelPreviewProps) {
  const layout = useMemo(
    () =>
      buildBarcodeLabelLayout({
        barcode,
        labelText,
        name,
        size,
        priceCents,
      }),
    [barcode, labelText, name, size, priceCents],
  );

  const barRuns = useMemo(
    () => collapseBarRuns(layout.bars.pattern, layout.bars.x, layout.bars.moduleWidth),
    [layout.bars.pattern, layout.bars.x, layout.bars.moduleWidth],
  );

  const descFontSize = Math.round(layout.desc.charHeight * 0.92);
  const priceFontSize = Math.round(layout.price.charHeight * 0.95);
  const hriFontSize = Math.round(layout.hri.charHeight * 0.92);

  return (
    <svg
      viewBox={`0 0 ${layout.width} ${layout.height}`}
      width="100%"
      role="img"
      aria-label={`Vista previa de etiqueta: ${layout.desc.text} ${layout.price.text}`}
      className={className}
      shapeRendering="crispEdges"
      style={{
        display: 'block',
        background: '#ffffff',
        border: '1px solid #d1d5db',
        borderRadius: 6,
      }}
    >
      <rect x={0} y={0} width={layout.width} height={layout.height} fill="#ffffff" />

      {(layout.desc.lines ?? [{ text: layout.desc.text, x: layout.desc.x, y: layout.desc.y, anchorX: layout.desc.anchorX }]).map((line, idx) => (
        <text
          key={`${idx}-${line.y}`}
          x={line.anchorX}
          y={line.y + layout.desc.charHeight * 0.8}
          textAnchor={textAnchorFor(layout.desc.align)}
          fill="#000000"
          fontFamily="ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
          fontWeight={700}
          fontSize={descFontSize}
          textLength={
            line.text.length * layout.desc.charWidth > layout.width - 32
              ? layout.width - 32
              : undefined
          }
          lengthAdjust="spacingAndGlyphs"
        >
          {line.text}
        </text>
      ))}

      {layout.hairline && (
        <rect
          x={layout.hairline.x}
          y={layout.hairline.y}
          width={layout.hairline.width}
          height={layout.hairline.height}
          fill="#000000"
        />
      )}

      <text
        x={layout.price.anchorX}
        y={layout.price.y + layout.price.charHeight * 0.82}
        textAnchor={textAnchorFor(layout.price.align)}
        fill="#000000"
        fontFamily="ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
        fontWeight={700}
        fontSize={priceFontSize}
        textLength={
          layout.price.text.length * layout.price.charWidth >
          (layout.hairline ? 140 : layout.width - 32)
            ? layout.hairline
              ? 140
              : layout.width - 32
            : undefined
        }
        lengthAdjust="spacingAndGlyphs"
      >
        {layout.price.text}
      </text>

      <g fill="#000000">
        {barRuns.map((run) => (
          <rect
            key={run.x}
            x={run.x}
            y={layout.bars.y}
            width={run.width}
            height={layout.bars.height}
          />
        ))}
      </g>

      <text
        x={layout.hri.anchorX}
        y={layout.hri.y + layout.hri.charHeight * 0.8}
        textAnchor={textAnchorFor(layout.hri.align)}
        fill="#000000"
        fontFamily="ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
        fontWeight={700}
        fontSize={hriFontSize}
      >
        {layout.hri.text}
      </text>
    </svg>
  );
}
