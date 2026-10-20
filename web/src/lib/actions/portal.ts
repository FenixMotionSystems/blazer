/** Mueve el nodo a <body> mientras existe. Un position:fixed dentro de un
 *  ancestro con container-type (o transform/filter/backdrop-filter) se posiciona
 *  y recorta respecto a ese ancestro y no al viewport: el modal no puede quedar
 *  atrapado dentro del cuadro del compositor. */
export function portal(node: HTMLElement) {
  document.body.appendChild(node);
  return {
    destroy() {
      node.remove();
    },
  };
}
