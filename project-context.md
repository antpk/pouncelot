# Project Context

## AI Agent Rules

### Python Environment Management
- **Mandatory Virtual Environment**: All Python-based agent tools and scripts must execute within a dedicated virtual environment located at `_bmad_venv/`.
- **No Global Installs**: Never install Python packages into the system Python. 
- **Execution Pattern**: Always use the explicit path to the venv interpreter for installations and executions (e.g., `./_bmad_venv/bin/python -m pip install ...` or `./_bmad_venv/bin/python script.py`).
- **Dependency Isolation**: The `_bmad_venv/` is strictly for BMad agent utility tools and must not be used for the actual product development.

### Documentation & Artifacts
- **Output Location**: Project artifacts (PRDs, Architecture, Stories) are stored in `_bmad-output/`.
- **Version Control**: All `.md` files within `_bmad-output/` should be tracked by Git to preserve the history of engineering decisions.
- **Volatility**: Only volatile/generated files (like `.venv/`, `__pycache__`, or temporary logs) should be ignored.

### Autonomy vs. Consultation
- **Autonomous Analysis**: Do not pause or request permission for routine investigative actions, such as reading files, searching the codebase, or performing technical research to gather context. Proceed with these tasks automatically.
- **Significant Decisions**: Stop and seek user input when faced with significant architectural choices, major refactors, changes to project structure, or decisions that require human preference/judgment.
