{{/* Common name/label helpers (kept boring on purpose: no subchart magic). */}}
{{- define "dataaigateway.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "dataaigateway.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name (include "dataaigateway.name" .) | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "dataaigateway.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "dataaigateway.labels" -}}
helm.sh/chart: {{ include "dataaigateway.chart" . }}
app.kubernetes.io/name: dataaigateway
app.kubernetes.io/component: app
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{- define "dataaigateway.selectorLabels" -}}
app.kubernetes.io/name: dataaigateway
app.kubernetes.io/component: app
{{- end -}}

{{/* P2b：数据面资源共用一套标签，只把 component 换成 data。 */}}
{{- define "dataaigateway.dataLabels" -}}
helm.sh/chart: {{ include "dataaigateway.chart" . }}
app.kubernetes.io/name: dataaigateway
app.kubernetes.io/component: data
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{- define "dataaigateway.dataSelectorLabels" -}}
app.kubernetes.io/name: dataaigateway
app.kubernetes.io/component: data
{{- end -}}

{{/* Secret holding database-url / jwt-secret / master-key (+ optional bootstrap admin). */}}
{{- define "dataaigateway.secretName" -}}
{{- if .Values.secrets.create -}}
{{- printf "%s-secrets" (include "dataaigateway.fullname" .) -}}
{{- else -}}
{{- required "secrets.existingSecret is required unless secrets.create=true" .Values.secrets.existingSecret -}}
{{- end -}}
{{- end -}}

{{- define "dataaigateway.image" -}}
{{- if .Values.image.digest -}}
{{- printf "%s@%s" .Values.image.repository .Values.image.digest -}}
{{- else -}}
{{- printf "%s:%s" .Values.image.repository (default .Chart.AppVersion .Values.image.tag) -}}
{{- end -}}
{{- end -}}

{{/* Audit archive claim: either the pre-created one or ours. */}}
{{- define "dataaigateway.auditClaimName" -}}
{{- if .Values.persistence.audit.existingClaim -}}
{{- .Values.persistence.audit.existingClaim -}}
{{- else -}}
{{- printf "%s-audit" (include "dataaigateway.fullname" .) -}}
{{- end -}}
{{- end -}}
