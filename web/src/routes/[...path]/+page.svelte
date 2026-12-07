<!--
  La app entera es el armazón de `+layout.svelte`: la barra, el chat, el coder,
  los Ajustes y el modal viven allí, montados, y aquí no hay nada que pintar.

  Esta ruta es la que declara las direcciones —`/chat/<id>`, `/ajustes/<sección>`,
  `/coder/<id>`, `/coder/remote/<id>`— y las lee `$lib/routes.ts`. Una sola
  página para todas ellas es lo que mantiene las vistas montadas al cambiar de
  dirección: con una página por vista, ir a Ajustes desmontaría el chat y se
  llevaría el borrador del cuadro y el scroll.
-->
