# Project, memoria, sesiones y workspaces

**Estado:** contrato de producto aceptado 2026-08-01

Este documento es la referencia pública para distinguir las entidades que
Blazer relaciona. `project` y `workspace` no son sinónimos.

## Entidades

### Project

Un proyecto es una entidad durable y aislada. Puede contener:

- memoria de proyecto;
- sesiones y su historial operativo;
- knowledge y agentes vinculados;
- uno o más jobs de Coder vinculados.

El proyecto es el contexto lógico que comparten la web, la TUI y el Coder
cuando están enlazados explícitamente al mismo proyecto.

### Workspace

Un workspace es exclusivamente un recurso de ejecución de `blazer-runner`.
Tiene un id del runner, un perfil, un `WORKSPACE.md`, archivos de trabajo y un
ciclo de vida:

- **efímero:** se crea para una necesidad concreta y puede ser recolectado;
- **persistente:** deja de ser recolectado automáticamente y puede reutilizarse.

Un workspace persistente no se convierte en proyecto. Si se promociona desde
una sesión vinculada a un proyecto, debe heredar el binding a ese proyecto.
Un workspace creado fuera de un proyecto conserva su ámbito independiente y no
aparece como workspace disponible dentro de otros proyectos.

El binding debe viajar con el workspace, no depender de un prompt o de una
convención de nombres. Para conservar la autonomía del runner, su metadata
solo contiene un `owner_scope` opcional: una cadena opaca que el runner
almacena y devuelve sin interpretar. El runner no conoce proyectos, sesiones
ni permisos.

El server es quien asigna el significado de `owner_scope` —actualmente puede
representar el slug de un proyecto— y quien aplica la autorización. Listar o
adjuntar un workspace por id debe comprobar que el contexto solicitante tiene
el mismo ámbito y registrar el acceso.

### Session

Una sesión es historial operativo append-only, normalmente almacenado como
JSONL. No es memoria curada y no debe sustituirla.

Las sesiones pueden pertenecer a un proyecto, pero su sincronización es
independiente de la sincronización de memoria.

### Coder

Un job de Coder puede bindearse a un proyecto. Ese binding le permite usar la
memoria de proyecto y mantiene su ejecución dentro de un workspace del runner
aislado para ese proyecto/job.

## Memoria

Blazer distingue tres ámbitos de memoria:

1. **Proyecto:** conocimiento y decisiones compartidos por las superficies
   vinculadas al proyecto.
2. **Surface:** memoria propia de una superficie concreta (por ejemplo, web,
   TUI, Coder o FenixPad), no ligada necesariamente a un proyecto.
3. **Global:** memoria transversal que solo debe usarse cuando se quiere
   compartir algo entre proyectos y superficies.

La vinculación es explícita y no se resuelve haciendo coincidir nombres.
Proyectos con nombres parecidos siguen siendo proyectos distintos hasta que el
usuario los enlaza de forma deliberada.

## Sync estilo Git

El servidor puede actuar como remoto para memoria y sesiones:

- la memoria de proyecto de una TUI puede sincronizarse con la memoria del
  proyecto web correspondiente;
- se puede sincronizar una sesión individual o un conjunto de sesiones;
- memoria y sesiones se seleccionan y sincronizan por separado;
- sincronizar memoria no arrastra sesiones, y sincronizar sesiones no arrastra
  memoria.

El vínculo remoto debe usar una identidad estable o un binding elegido por el
usuario, nunca el nombre visible de una carpeta como clave implícita.

## Aislamiento

El aislamiento se aplica en dos capas:

- el proyecto limita memoria, sesiones, knowledge, Coder y workspaces
  persistentes vinculados;
- el workspace limita la ejecución, el filesystem disponible y los artefactos
  del runner.

El runner transporta el `owner_scope` sin interpretarlo; el server mantiene la
relación entre ese valor y el proyecto y concentra el filtrado y la
autorización.

Un workspace efímero sigue teniendo el comportamiento normal del runner. La
promoción a persistente debe conservar el proyecto de origen cuando exista y
debe hacer explícito el ámbito cuando no exista.

La ausencia de este filtro no es una simple carencia de ergonomía: un workspace
persistente puede contener repositorios privados, toolchains, artefactos y
variables de entorno. Listarlo o adjuntarlo desde otro proyecto sería una fuga
de datos entre contextos. El binding persistido también es necesario para poder
auditar qué proyecto y qué sesiones han accedido a ese workspace.

## Estado de implementación

La memoria de proyecto, sus bindings y el sync multifichero ya tienen piezas
implementadas. El runner conserva ahora `owner_scope` como valor opaco; el
server lo asigna al crear/promocionar workspaces, filtra listar/adjuntar por
sesión y registra las decisiones de acceso. Los persistentes antiguos sin
ámbito no se migran ni se exponen a sesiones vinculadas.

Los jobs de Coder heredan el proyecto de la sesión que los lanza: su workspace
del runner recibe el mismo ámbito y sus herramientas de memoria/knowledge
apuntan a la memoria del proyecto. La UX de selección y diagnóstico de drivers
CDP/BiDi está implementada; el transporte BiDi queda separado como trabajo de
backend.

Fuentes de implementación: `crates/blazer-runner/src/workspace.rs`,
`crates/blazer-server/src/runner.rs`, `crates/blazer-core/src/tools/workspace.rs`
y `crates/blazer-server/src/agentes.rs`.
