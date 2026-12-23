// Add one object per observed decision:
// { id, title, context, defaultChoice, options: [
//   { value: 'baseline', title, description, href },
//   { value: 'A', title, description, href },
//   { value: 'B', title, description, href, requires: { otherDecisionId: ['baseline', 'A'] } }
// ] }
// defaultChoice defaults to 'baseline'. context, href and requires are optional.
// requires lists the compatible values of any other decision.
const decisions = [
  {
    id: 'D1',
    title: 'D1 · Clientes y apartados (F2)',
    context: 'Alta · estudio y caja. En 1024×768 al 130–150% se recortan controles de filtro y acciones; la devolución vencida (>60 días, sin reembolso automático) y la auditoría de cierre comparten una fila densa.',
    defaultChoice: 'baseline',
    options: [
      {
        value: 'baseline',
        title: 'D1-BASE · Diseño actual',
        description: 'Mantiene la barra de filtros y las acciones actuales sin cambios. Conserva el recorte horizontal en 1024×768 al 130–150%.',
        href: 'd1-apartados-baseline.html'
      },
      {
        value: 'A',
        title: 'D1-A · Filtros y acciones con ajuste de línea',
        description: 'Compacta controles y permite salto de línea para eliminar el recorte horizontal con un cambio mínimo de estructura.',
        href: 'd1-apartados-opcion-a.html'
      },
      {
        value: 'B',
        title: 'D1-B · Panel estructurado de prendas y auditoría',
        description: 'Separa filtros del detalle de cierre y devolución vencida para mejorar lectura de prendas, stock restaurado y estado sin reembolso automático.',
        href: 'd1-apartados-opcion-b.html'
      }
    ]
  },
  {
    id: 'D2',
    title: 'D2 · Configuración por rol (F6)',
    context: 'Alta · estudio y caja. En 1024×768 al 140–150% se recortan campos de sincronización (admin) y de impresora/etiquetas (caja).',
    defaultChoice: 'baseline',
    options: [
      {
        value: 'baseline',
        title: 'D2-BASE · Diseño actual',
        description: 'Conserva la cuadrícula actual de configuración. Mantiene el recorte horizontal en campos de sync e impresoras al 140–150%.',
        href: 'd2-config-baseline.html'
      },
      {
        value: 'A',
        title: 'D2-A · Rejilla adaptable a una columna',
        description: 'Apila campos verticalmente en anchos pequeños para evitar cualquier recorte horizontal manteniendo todas las secciones visibles.',
        href: 'd2-config-opcion-a.html'
      },
      {
        value: 'B',
        title: 'D2-B · Secciones agrupadas por tarea',
        description: 'Organiza sincronización, impresoras, etiquetas y supervisor en grupos plegables o pestañas para reducir el scroll en pantallas compactas.',
        href: 'd2-config-opcion-b.html'
      }
    ]
  },
  {
    id: 'D3',
    title: 'D3 · Foco inicial por teclado (F2–F6)',
    context: 'Media · estudio y caja. Al entrar a F2 Clientes, F3 Productos, F4 Inventario, F5 Corte y F6 Configuración, el foco queda en el encabezado en vez del control principal.',
    defaultChoice: 'baseline',
    options: [
      {
        value: 'baseline',
        title: 'D3-BASE · Comportamiento actual',
        description: 'El foco permanece en el encabezado en F2–F6, mientras F1, F7, F9 y F12 sí enfocan su campo principal.',
        href: 'd3-foco-teclado-baseline.html'
      },
      {
        value: 'A',
        title: 'D3-A · Foco directo al control primario',
        description: 'Sitúa el cursor automáticamente en la entrada o acción principal de cada vista F2–F6 para operar más rápido con teclado.',
        href: 'd3-foco-teclado-opcion-a.html'
      },
      {
        value: 'B',
        title: 'D3-B · Foco en región principal con salto rápido',
        description: 'Lleva el foco al encabezado de la vista activa con indicador visible y salto directo al control principal.',
        href: 'd3-foco-teclado-opcion-b.html'
      }
    ]
  },
  {
    id: 'D4',
    title: 'D4 · Reportes HM-B y estado sin conexión',
    context: 'Media · estudio y caja. En 1024×768 al 150% la tabla usa scroll interno; sin conexión, reportes exige servidor mientras inventario CSV exporta en local y el banner solo muestra la última sincronización.',
    defaultChoice: 'baseline',
    options: [
      {
        value: 'baseline',
        title: 'D4-BASE · Diseño y aviso actuales',
        description: 'Conserva el contenedor con scroll interno y el banner actual con fecha de última sincronización.',
        href: 'd4-reportes-offline-baseline.html'
      },
      {
        value: 'A',
        title: 'D4-A · Banner explícito de capacidades sin conexión',
        description: 'Distingue claramente qué acciones siguen operando en local (inventario CSV) y cuáles requieren conexión (reportes), manteniendo el scroll contenido.',
        href: 'd4-reportes-offline-opcion-a.html'
      },
      {
        value: 'B',
        title: 'D4-B · Estado sin conexión y vista compacta en reportes',
        description: 'Combina el aviso explícito de red con una lectura compacta de indicadores y detalle para evitar desplazamiento horizontal interno en 1024×768 al 150%.',
        href: 'd4-reportes-offline-opcion-b.html'
      }
    ]
  }
];

const decisionList = document.querySelector('#decisions');
const notes = document.querySelector('#notes');
const selection = document.querySelector('#selection');
const compatibility = document.querySelector('#compatibility');
const copyButton = document.querySelector('#copy');

function element(tag, className, content) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (content !== undefined) node.textContent = content;
  return node;
}

function renderDecisions() {
  if (!decisions.length) {
    decisionList.append(element('p', 'panel subtle', 'Pendiente de la revisión de la versión instalada.'));
  }

  for (const decision of decisions) {
    const fieldset = element('fieldset', 'panel decision');
    fieldset.append(element('legend', '', decision.title));
    if (decision.context) fieldset.append(element('p', 'subtle', decision.context));
    const options = element('div', 'decision-options');

    for (const option of decision.options) {
      const card = element('div', 'decision-option');
      const label = element('label');
      const radio = element('input');
      radio.type = 'radio';
      radio.name = decision.id;
      radio.value = option.value;
      radio.checked = option.value === (decision.defaultChoice ?? 'baseline');
      label.append(radio, document.createTextNode(option.title));
      card.append(label, element('p', '', option.description));
      if (option.href) {
        const link = element('a', '', 'Abrir demostración →');
        link.href = option.href;
        link.dataset.demo = '';
        card.append(link);
      }
      options.append(card);
    }
    fieldset.append(options);
    decisionList.append(fieldset);
  }
}

function updateSelection() {
  const selected = new Map();
  for (const decision of decisions) {
    const radio = Array.from(decisionList.querySelectorAll('input:checked'))
      .find(input => input.name === decision.id);
    selected.set(decision.id, decision.options.find(option => option.value === radio?.value));
  }

  const errors = [];
  const lines = ['Etapa 4: HM-B', 'Etapa 2: Opción A'];
  for (const decision of decisions) {
    const option = selected.get(decision.id);
    lines.push(decision.title + ': ' + (option?.title ?? 'Pendiente'));
    if (!option) continue;
    for (const [otherId, allowed] of Object.entries(option.requires ?? {})) {
      if (!allowed.includes(selected.get(otherId)?.value)) {
        const otherDecision = decisions.find(item => item.id === otherId);
        errors.push(decision.title + ' · ' + option.title + ' requiere una opción compatible en ' + (otherDecision?.title ?? otherId) + '.');
      }
    }
  }
  if (notes.value.trim()) lines.push('Detalles: ' + notes.value.trim());
  selection.textContent = lines.join('\n');
  compatibility.hidden = errors.length === 0;
  compatibility.textContent = errors.join(' ');
  copyButton.disabled = errors.length > 0;
}

function updateDemoLinks() {
  for (const link of document.querySelectorAll('[data-demo]')) {
    const rawHref = link.getAttribute('href');
    if (!rawHref) continue;
    const url = new URL(rawHref, window.location.href);
    url.searchParams.set('viewport', viewport.value);
    url.searchParams.set('scale', scale.value);
    link.href = url.href;
  }
}

document.querySelectorAll('.preview').forEach(preview => {
  for (let i = 0; i < 40; i++) preview.append(element('span'));
});
renderDecisions();
decisionList.addEventListener('change', updateSelection);
notes.addEventListener('input', updateSelection);
copyButton.addEventListener('click', () => copyText(selection.textContent));
viewport.addEventListener('change', updateDemoLinks);
scale.addEventListener('change', updateDemoLinks);
document.querySelector('#reset').addEventListener('click', updateDemoLinks);
updateDemoLinks();
updateSelection();
